// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps classes, interfaces, traits, methods and scripts from the
//   new model, with every call expression as an explicit call site and annotation uses.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Groovy model to CodeGraph nodes and edges.
//!
//! classes, enums, records and script classes are Class nodes,
//! interfaces, traits and annotation types Interface nodes, contained by the file or the
//! enclosing class; methods, constructors, the script body and field initializers are
//! Function nodes. Imports are Imports. Every call expression is an explicit call site:
//! the ones that cannot be proved carry their reason, the others are left to
//! `groovy_bindings`.

use crate::extractor::GroovyIR;
use crate::model::Receiver;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use codegraph_parser_api::{with_embedding_text, CommentSyntax};

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["//"], block: &[("/*", "*/")] };

/// `annotation_uses` = [{element, annotation}] when the declaration has any.
fn with_annotation_uses(props: PropertyMap, uses: &[(String, String)]) -> PropertyMap {
    if uses.is_empty() {
        return props;
    }
    let list: Vec<serde_json::Value> = uses.iter().map(|(element, annotation)| serde_json::json!({"element": element, "annotation": annotation})).collect();
    props.with("annotation_uses", serde_json::Value::Array(list).to_string())
}

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &GroovyIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let m = &ir.model;
    let imports: Vec<_> = m
        .imports
        .iter()
        .map(|i| json!({"path": i.path, "member": i.member, "alias": i.alias, "star": i.star, "static": i.is_static}))
        .collect();
    let mut file_props = PropertyMap::new()
        .with("name", ir.module.name.clone())
        .with("path", ir.module.path.clone())
        .with("language", "groovy")
        .with("line_count", ir.module.line_count as i64)
        .with("groovy_imports", serde_json::to_string(&imports).unwrap());
    if let Some(p) = &m.package {
        file_props = file_props.with("groovy_package", p.clone());
    }
    if !m.metaclass.is_empty() {
        file_props = file_props.with("groovy_metaclass", serde_json::to_string(&m.metaclass).unwrap());
    }
    let file_id = graph.add_node(NodeType::CodeFile, file_props).map_err(graph_error)?;

    let mut class_ids: Vec<NodeId> = Vec::with_capacity(m.classes.len());
    let (mut classes_out, mut traits_out) = (Vec::new(), Vec::new());
    for c in &m.classes {
        let interface = matches!(c.kind, "interface" | "trait" | "annotation");
        let props = PropertyMap::new()
            .with("name", c.name.clone())
            .with("qualified_name", c.qualified.clone())
            .with("path", path.clone())
            .with("language", "groovy")
            .with("groovy_kind", c.kind)
            .with("groovy_extends", serde_json::to_string(&c.extends).unwrap())
            .with("groovy_implements", serde_json::to_string(&c.implements).unwrap())
            .with("groovy_fields", serde_json::to_string(&c.fields).unwrap())
            .with("groovy_field_types", serde_json::to_string(&c.field_types).unwrap())
            .with("visibility", "public")
            .with("line_start", c.line as i64)
            .with("line_end", c.last_line as i64)
            .with("is_abstract", interface);
        let props = with_annotation_uses(props, &c.annotations);
        let id = graph.add_node(if interface { NodeType::Interface } else { NodeType::Class }, props).map_err(graph_error)?;
        let parent = c.outer.map(|o| class_ids[o]).unwrap_or(file_id);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        class_ids.push(id);
        if interface {
            traits_out.push(id);
        } else {
            classes_out.push(id);
        }
    }

    let mut method_ids: Vec<NodeId> = Vec::with_capacity(m.methods.len());
    for x in &m.methods {
        let c = &m.classes[x.class];
        let (name, kind) = match x.name.as_str() {
            "<init>" => (c.name.rsplit('$').next().unwrap_or(&c.name).to_string(), "constructor"),
            "run" if x.synthetic => ("run".to_string(), "script_body"),
            n => (n.to_string(), "method"),
        };
        let (line, last) = if x.synthetic { (c.line, c.last_line) } else { (x.line, x.last_line) };
        let props = PropertyMap::new()
            .with("name", name)
            .with("qualified_name", format!("{}.{}", c.qualified, x.name))
            .with("path", path.clone())
            .with("language", "groovy")
            .with("groovy_kind", kind)
            .with("groovy_method", x.name.clone())
            .with("groovy_params", x.params as i64)
            .with("groovy_min_params", x.min_params as i64)
            .with("groovy_varargs", x.varargs)
            .with("groovy_param_types", serde_json::to_string(&x.param_types).unwrap())
            .with("groovy_result", x.result.clone().unwrap_or_default())
            .with("visibility", "public")
            .with("is_static", x.is_static)
            .with("is_async", false)
            .with("line_start", line as i64)
            .with("line_end", last as i64);
        let props = with_annotation_uses(props, &x.annotations);
        let props = with_embedding_text(props, &ir.source, line, last, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        graph.add_edge(class_ids[x.class], id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        method_ids.push(id);
    }

    for (index, id) in method_ids.iter().enumerate() {
        let operators: Vec<_> = m.operators.iter().filter(|o| o.method == index)
            .map(|o| json!({"callee": o.name, "path": o.path, "owner": m.classes[m.methods[index].class].qualified, "line": o.line, "column": o.column, "startByte": o.start, "endByte": o.end}))
            .collect();
        if !operators.is_empty() {
            let props = graph.get_node(*id).map_err(graph_error)?.properties.clone().with("groovy_operators", serde_json::to_string(&operators).unwrap());
            graph.update_node_properties(*id, props).map_err(graph_error)?;
        }
    }

    let mut import_ids = Vec::new();
    for i in &m.imports {
        let name = match &i.member {
            Some(member) => format!("{}.{member}", i.path),
            None if i.star => format!("{}.*", i.path),
            None => i.path.clone(),
        };
        let target = graph
            .add_node(NodeType::Module, PropertyMap::new().with("name", name).with("is_external", "true").with("language", "groovy"))
            .map_err(graph_error)?;
        let mut props = PropertyMap::new().with("import_line", i.line as i64).with("groovy_static", i.is_static);
        if let Some(a) = &i.alias {
            props = props.with("groovy_alias", a.clone());
        }
        graph.add_edge(file_id, target, EdgeType::Imports, props).map_err(graph_error)?;
        import_ids.push(target);
    }

    // Field initializers of a class run in its constructors: one initializer node per class.
    let mut initializers: HashMap<usize, NodeId> = HashMap::new();
    let mut sites: HashMap<NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    let mut named: HashMap<NodeId, Vec<serde_json::Value>> = HashMap::new();
    for call in &m.calls {
        let caller = match call.method {
            Some(i) => method_ids[i],
            None => match initializers.get(&call.class) {
                Some(id) => *id,
                None => {
                    let c = &m.classes[call.class];
                    let props = PropertyMap::new()
                        .with("name", format!("{}.<initializer>", c.name))
                        .with("qualified_name", format!("{}.<initializer>", c.qualified))
                        .with("path", path.clone())
                        .with("language", "groovy")
                        .with("groovy_kind", "initializer")
                        .with("line_start", c.line as i64)
                        .with("line_end", c.last_line as i64);
                    let props = with_embedding_text(props, &ir.source, c.line, c.last_line, &COMMENTS);
                    let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
                    graph.add_edge(class_ids[call.class], id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
                    initializers.insert(call.class, id);
                    id
                }
            },
        };
        let locals = call.method.map(|i| m.methods[i].locals.as_slice()).unwrap_or(&[]);
        let fields = &m.classes[call.class].fields;
        let (receiver, reason) = match &call.receiver {
            Receiver::Implicit => ("implicit".to_string(), if locals.contains(&call.name) { Some("local_variable") } else { None }),
            Receiver::This => ("this".to_string(), None),
            Receiver::Super => ("super".to_string(), None),
            Receiver::New => ("new".to_string(), None),
            Receiver::Var(v) => (
                format!("var:{v}"),
                if locals.contains(v) || fields.contains(v) || !v.chars().next().is_some_and(char::is_uppercase) { Some("receiver_variable") } else { None },
            ),
            Receiver::Expr => ("expr".to_string(), Some("receiver_expression")),
        };
        let reason = if call.reason.is_some() {
            call.reason
        } else if call.closure_depth > 0 && matches!(call.receiver, Receiver::Implicit | Receiver::This) {
            Some("closure_delegate")
        } else if call.args.is_none() {
            Some("spread_arguments")
        } else {
            reason
        };
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", call.line, call.start), "callee": call.name, "rawCallee": call.name,
                           "kind": call.kind, "receiver": receiver, "args": call.args, "closureDepth": call.closure_depth,
                           "owner": m.classes[call.class].qualified, "line": call.line, "column": call.column,
                           "startByte": call.start, "endByte": call.end, "isDirect": true, "resolutionStatus": "unresolved",
                           "reason": reason.unwrap_or("scope"), "enumConstant": call.enum_constant});
        if let Some(p) = &call.path {
            value["path"] = json!(p);
        }
        if let Some(c) = &call.closures {
            value["closures"] = json!(c);
        }
        if call.arg_types.as_ref().is_some_and(|t| t.iter().any(|t| !t.is_null())) {
            value["argTypes"] = json!(call.arg_types);
        }
        if call.value {
            value["callSiteId"] = json!(format!("{path}:{}:{}:value", call.line, call.start));
            value["args"] = json!(-2);
            named.entry(caller).or_default().push(value);
            continue;
        }
        let entry = sites.entry(caller).or_default();
        if !entry.0.contains(&call.name) {
            entry.0.push(call.name.clone());
        }
        entry.1.push(value);
    }
    // the methods named as values, no calls
    for (caller, list) in named {
        let props = graph.get_node(caller).map_err(graph_error)?.properties.clone().with("function_value_sites", serde_json::to_string(&list).unwrap());
        graph.update_node_properties(caller, props).map_err(graph_error)?;
    }
    for (caller, (names, values)) in sites {
        let node = graph.get_node(caller).map_err(graph_error)?;
        let props = node
            .properties
            .clone()
            .with("unresolved_call_sites", serde_json::to_string(&values).unwrap())
            .with("unresolved_calls", names);
        graph.update_node_properties(caller, props).map_err(graph_error)?;
    }

    Ok(FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions: method_ids,
        classes: classes_out,
        traits: traits_out,
        imports: import_ids,
        parse_time: Duration::ZERO,
        line_count: ir.module.line_count,
        byte_count: 0,
    })
}

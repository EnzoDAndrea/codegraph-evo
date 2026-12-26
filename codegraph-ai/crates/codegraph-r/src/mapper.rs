// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper around the R model: Function nodes,
//   file-level bindings, package metadata properties and unresolved call sites.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the R model to CodeGraph nodes and edges.
//!
//! top-level function definitions are Function nodes; the bindings of the
//! file, in source order, and the package metadata of DESCRIPTION/NAMESPACE are properties
//! of the CodeFile, which `r_bindings` reads. Every site is an unresolved call site of its
//! caller (the top-level Function around it, else the file).

use crate::extractor::{Content, RIR};
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{with_embedding_text, CommentSyntax, FileInfo, ParserError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["#"], block: &[] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &RIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let mut props = PropertyMap::new()
        .with("name", ir.module.name.clone())
        .with("path", path.clone())
        .with("language", "r")
        .with("line_count", ir.module.line_count as i64);
    match &ir.content {
        Content::Description(d) => {
            props = props.with("r_kind", "description").with("r_collate", d.collate.clone());
            if let Some(p) = &d.package {
                props = props.with("r_package", p.clone());
            }
        }
        Content::Namespace(n) => {
            props = props.with("r_kind", "namespace").with("r_exports", n.exports.clone()).with("r_export_patterns", n.export_patterns.clone());
        }
        Content::Source(m) => {
            props = props
                .with("r_kind", "source")
                .with("r_bindings", serde_json::to_string(&m.bindings).unwrap())
                .with("r_dynamic_scope", m.dynamic_scope);
            if !m.superassigned.is_empty() {
                props = props.with("r_superassigned", m.superassigned.clone());
            }
            if !m.field_writes.is_empty() {
                props = props.with("r6_field_writes", serde_json::to_string(&m.field_writes).unwrap());
            }
            if m.field_dynamic {
                props = props.with("r6_field_dynamic", true);
            }
        }
    }
    let file_id = graph.add_node(NodeType::CodeFile, props).map_err(graph_error)?;
    let mut info = FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions: Vec::new(),
        classes: Vec::new(),
        traits: Vec::new(),
        imports: Vec::new(),
        parse_time: Duration::ZERO,
        line_count: ir.module.line_count,
        byte_count: 0,
    };
    let Content::Source(model) = &ir.content else { return Ok(info) };

    let mut function_ids = Vec::with_capacity(model.functions.len());
    for (index, f) in model.functions.iter().enumerate() {
        let mut props = PropertyMap::new()
            .with("name", f.name.clone())
            .with("qualified_name", f.name.clone())
            .with("path", path.clone())
            .with("language", "r")
            .with("r_function", index as i64)
            .with("signature", f.signature.clone())
            .with("visibility", "public")
            .with("line_start", f.line_start as i64)
            .with("line_end", f.line_end as i64);
        if !f.parameters.is_empty() {
            props = props.with("parameters", f.parameters.clone());
        }
        if let Some(c) = &f.complexity {
            props = props
                .with("complexity", c.cyclomatic_complexity as i64)
                .with("complexity_grade", c.grade().to_string())
                .with("complexity_branches", c.branches as i64)
                .with("complexity_loops", c.loops as i64)
                .with("complexity_logical_ops", c.logical_operators as i64)
                .with("complexity_nesting", c.max_nesting_depth as i64)
                .with("complexity_exceptions", c.exception_handlers as i64)
                .with("complexity_early_returns", c.early_returns as i64);
        }
        let props = with_embedding_text(props, &ir.source, f.line_start, f.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        function_ids.push(id);
        info.functions.push(id);
    }

    // R6 classes (Class), their methods and the nested functions (Function nodes without `r_function`:
    // searchable, never call targets)
    let mut class_ids = Vec::with_capacity(model.classes.len());
    for c in &model.classes {
        let mut props = PropertyMap::new()
            .with("name", c.name.clone())
            .with("qualified_name", c.name.clone())
            .with("path", path.clone())
            .with("language", "r")
            // a Reference class is a Class of its own kind
            .with(if c.refclass { "r_refclass" } else { "r_r6" }, "class")
            .with("signature", c.signature.clone())
            .with("visibility", "public")
            .with("line_start", c.line_start as i64)
            .with("line_end", c.line_end as i64);
        if let Some(parent) = &c.inherit {
            props = props.with(if c.refclass { "r_refclass_contains" } else { "r6_inherit" }, parent.clone());
        }
        // portability and the elements that are not methods
        if !c.refclass { props = props.with("r6_portable", match c.portable {
            Some(true) => "true",
            Some(false) => "false",
            None => "unknown",
        }); }
        if c.open {
            props = props.with("r_refclass_open", true);
        }
        if !c.fields.is_empty() {
            props = props.with("r6_fields", c.fields.iter().map(|(kind, name)| format!("{kind}:{name}")).collect::<Vec<_>>());
        }
        if !c.field_values.is_empty() {
            props = props.with("r6_field_values", c.field_values.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>());
        }
        let props = with_embedding_text(props, &ir.source, c.line_start, c.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Class, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        class_ids.push(id);
        info.classes.push(id);
    }
    let mut member_ids: Vec<NodeId> = Vec::with_capacity(model.members.len());
    for m in &model.members {
        let mut props = PropertyMap::new()
            .with("name", m.name.clone())
            .with("qualified_name", m.qualified.clone())
            .with("path", path.clone())
            .with("language", "r")
            .with("signature", m.signature.clone())
            .with("visibility", if m.r6 == Some("private") { "private" } else { "public" })
            .with("references_tracked", false)
            .with("line_start", m.line_start as i64)
            .with("line_end", m.line_end as i64);
        props = match (m.r6, m.class) {
            (Some(_), Some(class)) if model.classes[class].refclass => props.with("r_refclass", "method").with("parent_class", model.classes[class].name.clone()),
            (Some(kind), Some(class)) => props.with("r_r6", kind).with("parent_class", model.classes[class].name.clone()),
            _ => props.with("r_nested", true),
        };
        if !m.parameters.is_empty() {
            props = props.with("parameters", m.parameters.clone());
        }
        let props = with_embedding_text(props, &ir.source, m.line_start, m.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        let owner = match (m.class, m.parent_member, m.parent_function) {
            (Some(c), _, _) => class_ids[c],
            (None, Some(p), _) => member_ids[p],
            (None, None, Some(f)) => function_ids[f],
            _ => file_id,
        };
        graph.add_edge(owner, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        member_ids.push(id);
        info.functions.push(id);
    }

    for library in &model.libraries {
        let id = graph
            .add_node(NodeType::Module, PropertyMap::new().with("name", library.clone()).with("is_external", "true").with("language", "r"))
            .map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Imports, PropertyMap::new()).map_err(graph_error)?;
        info.imports.push(id);
    }

    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<Value>)> = HashMap::new();
    let mut order: Vec<NodeId> = Vec::new();
    let mut values: HashMap<NodeId, Vec<Value>> = HashMap::new();
    for site in &model.sites {
        // a site in an R6 method is the method's
        let caller = site.owner.map(|m| member_ids[m]).or(site.caller.map(|c| function_ids[c])).unwrap_or(file_id);
        // a member site `x$f()` is named `f` (its simple name, as the callers and impact
        // candidates compare it), with `member` and the receiver kept apart
        let callee = match (&site.package, &site.operator) {
            (Some(p), Some(op)) => format!("{p}{op}{}", site.name),
            _ => site.name.clone(),
        };
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start_byte), "callee": callee, "rawCallee": site.name,
                              "kind": "call", "line": site.line, "column": site.col, "startByte": site.start_byte, "endByte": site.end_byte,
                              "reason": "r_scope", "isDirect": true, "resolutionStatus": "unresolved", "inFunction": site.in_function});
        if let Some(p) = &site.package {
            value["package"] = json!(p);
            value["operator"] = json!(site.operator);
        }
        if site.local {
            value["local"] = json!(true);
            if let Some(t) = site.local_target {
                value["localTarget"] = json!(member_ids[t]);
            }
        }
        if site.quoted {
            value["quoted"] = json!(true);
        }
        if site.member {
            value["member"] = json!(true);
            if let Some(receiver) = &site.receiver {
                value["receiver"] = json!(receiver);
            }
            if site.receiver_local {
                value["receiverLocal"] = json!(true);
            }
            if let Some((base, field, via)) = &site.receiver_field {
                value["receiverField"] = json!({"base": base, "field": field, "via": via});
            }
            if site.receiver_get {
                value["receiverVia"] = json!("get");
            }
            if let Some(class) = &site.receiver_new {
                value["receiverNew"] = json!(class);
            }
            if site.receiver_expression {
                value["receiverKind"] = json!("expression");
            }
        }
        if site.value {
            value["callSiteId"] = json!(format!("{}:value", value["callSiteId"].as_str().unwrap_or("")));
            values.entry(caller).or_default().push(value);
            continue;
        }
        let entry = unresolved.entry(caller).or_insert_with(|| {
            order.push(caller);
            Default::default()
        });
        if !entry.0.contains(&callee) {
            entry.0.push(callee);
        }
        entry.1.push(value);
    }
    // the functions named as values, no calls
    for (caller, list) in values {
        let props = graph.get_node(caller).map_err(graph_error)?.properties.clone().with("function_value_sites", serde_json::to_string(&list).unwrap());
        graph.update_node_properties(caller, props).map_err(graph_error)?;
    }
    for caller in order {
        let (names, sites) = &unresolved[&caller];
        let node = graph.get_node(caller).map_err(graph_error)?;
        let props = node
            .properties
            .clone()
            .with("unresolved_call_sites", serde_json::to_string(sites).unwrap())
            .with("unresolved_calls", names.clone());
        graph.update_node_properties(caller, props).map_err(graph_error)?;
    }
    Ok(info)
}

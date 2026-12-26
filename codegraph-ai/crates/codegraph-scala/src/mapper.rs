// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps objects, classes, enums, traits and member defs from the
//   new model, keeps import scopes and records call sites as unresolved, with annotation uses.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Scala model to CodeGraph nodes and edges.
//!
//! objects, classes and enums are Class nodes and traits Interface
//! nodes; member defs are Function nodes of their template. The templates, methods and
//! import scopes of the file are kept on the CodeFile for `scala_bindings`; every site is an
//! unresolved call site of its caller (the member def around it, else the file).

use crate::extractor::ScalaIR;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{with_embedding_text, CommentSyntax, FileInfo, ParserError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// `annotation_uses` = [{element, annotation}] when the declaration has any.
fn with_annotation_uses(props: PropertyMap, uses: &[(String, String)]) -> PropertyMap {
    if uses.is_empty() {
        return props;
    }
    let list: Vec<Value> = uses.iter().map(|(element, annotation)| json!({"element": element, "annotation": annotation})).collect();
    props.with("annotation_uses", Value::Array(list).to_string())
}

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["//"], block: &[("/*", "*/")] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &ScalaIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                .with("path", path.clone())
                .with("language", "scala")
                .with("line_count", ir.module.line_count as i64)
                .with("scala_model", json!({"package": model.package, "templates": model.templates, "methods": model.methods, "scopes": model.scopes, "packageSets": model.package_sets}).to_string()),
        )
        .map_err(graph_error)?;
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

    let mut template_ids = Vec::with_capacity(model.templates.len());
    for (index, t) in model.templates.iter().enumerate() {
        // the synthetic `<file>$package` object has no node; its defs belong to the file
        if t.synthetic {
            template_ids.push(file_id);
            continue;
        }
        // a package object (`pkg.name.package`) is named after its package `name`
        let simple = if t.kind == "package" { t.name.strip_suffix(".package").unwrap_or(&t.name) } else { &t.name };
        let props = PropertyMap::new()
            .with("name", simple.rsplit('.').next().unwrap_or("").to_owned())
            .with("qualified_name", t.name.clone())
            .with("path", path.clone())
            .with("language", "scala")
            .with("scala_template", index as i64)
            .with("scala_kind", t.kind)
            .with("visibility", "public")
            .with("is_abstract", t.kind == "trait")
            .with("line_start", t.line_start as i64)
            .with("line_end", t.line_end as i64);
        let props = with_annotation_uses(props, &t.annotations);
        let props = with_embedding_text(props, &ir.source, t.line_start, t.line_end, &COMMENTS);
        let node_type = if t.kind == "trait" { NodeType::Interface } else { NodeType::Class };
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        let owner = t.outer.map(|o| template_ids[o]).unwrap_or(file_id);
        graph.add_edge(owner, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        if t.kind == "trait" {
            info.traits.push(id);
        } else {
            info.classes.push(id);
        }
        template_ids.push(id);
    }

    let mut method_ids = Vec::with_capacity(model.methods.len());
    for (index, m) in model.methods.iter().enumerate() {
        let owner = &model.templates[m.template];
        let mut props = PropertyMap::new()
            .with("name", m.name.clone())
            .with("qualified_name", format!("{}.{}", owner.name, m.name))
            .with("path", path.clone())
            .with("language", "scala")
            .with("scala_method", index as i64)
            .with("signature", m.signature.clone())
            .with("visibility", m.visibility)
            .with("is_static", owner.kind == "object")
            .with("is_async", false)
            .with("is_abstract", m.is_abstract)
            .with("parent_class", owner.name.clone())
            .with("line_start", m.line_start as i64)
            .with("line_end", m.line_end as i64);
        if !m.parameters.is_empty() {
            props = props.with("parameters", m.parameters.clone());
        }
        if let Some(c) = &m.complexity {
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
        let props = with_annotation_uses(props, &m.annotations);
        let props = with_embedding_text(props, &ir.source, m.line_start, m.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        graph.add_edge(template_ids[m.template], id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        method_ids.push(id);
        info.functions.push(id);
    }

    // a function of a method: a target of the calls around it, found by the common type flow
    for (name, method, first, last, signature) in &model.local_functions {
        let props = PropertyMap::new()
            .with("name", name.clone())
            .with("qualified_name", method.map_or(name.clone(), |m| format!("{}.{}.{name}", model.templates[model.methods[m].template].name, model.methods[m].name)))
            .with("path", path.clone())
            .with("language", "scala")
            .with("scala_local", true)
            .with("signature", signature.clone())
            .with("visibility", "private")
            .with("line_start", *first as i64)
            .with("line_end", *last as i64);
        let props = with_embedding_text(props, &ir.source, *first, *last, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        graph.add_edge(method.map_or(file_id, |m| method_ids[m]), id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        info.functions.push(id);
    }

    let mut modules: HashMap<String, NodeId> = HashMap::new();
    for text in &model.import_texts {
        let id = match modules.get(text) {
            Some(id) => *id,
            None => {
                let id = graph
                    .add_node(NodeType::Module, PropertyMap::new().with("name", text.clone()).with("is_external", "true"))
                    .map_err(graph_error)?;
                modules.insert(text.clone(), id);
                id
            }
        };
        graph.add_edge(file_id, id, EdgeType::Imports, PropertyMap::new()).map_err(graph_error)?;
        info.imports.push(id);
    }

    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<Value>)> = HashMap::new();
    let mut order: Vec<NodeId> = Vec::new();
    for site in &model.sites {
        let caller = site.caller.map(|c| method_ids[c]).unwrap_or(file_id);
        let callee = match &site.qualifier {
            Some(q) => format!("{q}.{}", site.name),
            None if site.expr_receiver => format!(".{}", site.name),
            None => site.name.clone(),
        };
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start_byte), "callee": callee, "rawCallee": site.name,
                              "kind": site.kind, "line": site.line, "column": site.col, "startByte": site.start_byte, "endByte": site.end_byte,
                              "reason": "scala_scope", "isDirect": true, "resolutionStatus": "unresolved",
                              "imports": site.imports, "package": site.package, "packages": site.packages});
        if site.type_applied {
            value["typeApplied"] = json!(true);
        }
        if let Some(q) = &site.qualifier {
            value["qualifier"] = json!(q);
        }
        if let Some(a) = site.args {
            value["args"] = json!(a);
        }
        if let Some(t) = site.template {
            value["template"] = json!(t);
        }
        if site.local {
            value["local"] = json!(true);
        }
        if site.assigned {
            value["assigned"] = json!(true);
        }
        if site.expr_receiver {
            value["exprReceiver"] = json!(true);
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

    // type members as Type nodes, searchable by name. They are added after the call sites, carry no
    // `scala_template`/`scala_method` key and stay out of `scala_model`, so no call or reference can target them.
    for alias in &model.type_aliases {
        let props = PropertyMap::new()
            .with("name", alias.name.clone())
            .with("qualified_name", alias.qualified.clone())
            .with("path", path.clone())
            .with("language", "scala")
            .with("scala_kind", "type")
            .with("visibility", alias.visibility)
            .with("line_start", alias.line_start as i64)
            .with("line_end", alias.line_end as i64)
            .with("references_tracked", false);
        let props = with_embedding_text(props, &ir.source, alias.line_start, alias.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Type, props).map_err(graph_error)?;
        let container = alias.template.map(|t| template_ids[t]).unwrap_or(file_id);
        graph.add_edge(container, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }
    Ok(info)
}

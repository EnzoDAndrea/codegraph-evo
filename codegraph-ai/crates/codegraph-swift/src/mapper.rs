// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps types, functions, imports and manifest targets from the
//   new model and records every call site as an unresolved site with annotation uses; replaces the old tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Swift model to CodeGraph nodes and edges.
//!
//! classes, structs, enums and actors are Class nodes and protocols
//! Interface nodes; functions, initializers and deinitializers are Function nodes of their
//! type (extension members of the file, with the extended type as `parent_class`; local
//! functions of their function). The imports, types and functions of the file (and the
//! targets of a SwiftPM manifest) are kept on the CodeFile for `swift_bindings`; every site
//! is an unresolved call site of its caller (the function around it, else the file).

use crate::extractor::SwiftIR;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{with_embedding_text, CommentSyntax, FileInfo, ParserError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["///", "//"], block: &[("/**", "*/"), ("/*", "*/")] };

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

pub fn ir_to_graph(ir: &SwiftIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let functions: Vec<Value> = model
        .functions
        .iter()
        .map(|f| {
            let mut v = serde_json::to_value(f).unwrap();
            v["fullName"] = json!(f.full_name());
            v
        })
        .collect();
    let mut summary = json!({"imports": model.imports, "types": model.types, "functions": functions, "globals": model.globals, "typealiases": model.typealiases});
    if let Some(t) = &model.targets {
        summary["targets"] = json!(t);
    }
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                .with("path", path.clone())
                .with("language", "swift")
                .with("line_count", ir.module.line_count as i64)
                .with("swift_model", summary.to_string()),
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

    let mut type_ids: Vec<Option<NodeId>> = Vec::with_capacity(model.types.len());
    for (index, t) in model.types.iter().enumerate() {
        if t.kind == "extension" {
            type_ids.push(None);
            continue;
        }
        let props = PropertyMap::new()
            .with("name", t.name.rsplit('.').next().unwrap_or("").to_owned())
            .with("qualified_name", t.name.clone())
            .with("path", path.clone())
            .with("language", "swift")
            .with("swift_type", index as i64)
            .with("swift_kind", t.kind)
            .with("visibility", t.visibility)
            .with("is_abstract", t.kind == "protocol")
            .with("line_start", t.line_start as i64)
            .with("line_end", t.line_end as i64);
        let props = with_annotation_uses(props, &t.annotations);
        let props = with_embedding_text(props, &ir.source, t.line_start, t.line_end, &COMMENTS);
        let protocol = t.kind == "protocol";
        let id = graph.add_node(if protocol { NodeType::Interface } else { NodeType::Class }, props).map_err(graph_error)?;
        let owner = t.outer.and_then(|o| type_ids[o]).unwrap_or(file_id);
        graph.add_edge(owner, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        if protocol {
            info.traits.push(id);
        } else {
            info.classes.push(id);
        }
        type_ids.push(Some(id));
    }

    let mut function_ids = Vec::with_capacity(model.functions.len());
    for (index, f) in model.functions.iter().enumerate() {
        let owner = f.owner.map(|o| &model.types[o]);
        let full = f.full_name();
        let qualified = match owner {
            Some(t) => format!("{}.{full}", t.name),
            None => full.clone(),
        };
        let mut props = PropertyMap::new()
            .with("name", f.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", "swift")
            .with("swift_function", index as i64)
            .with("swift_full_name", full)
            .with("swift_kind", f.kind)
            .with("swift_name_line", f.name_line as i64)
            .with("swift_name_col", f.name_col as i64)
            .with("signature", f.signature.clone())
            .with("visibility", f.visibility)
            .with("is_static", f.is_static || f.is_class)
            .with("is_async", f.signature.contains(" async"))
            .with("is_abstract", !f.has_body)
            .with("line_start", f.line_start as i64)
            .with("line_end", f.line_end as i64);
        if let Some(t) = owner {
            props = props.with("parent_class", t.name.clone()).with("is_method", "true");
        }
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
        let props = with_annotation_uses(props, &f.annotations);
        let props = if f.has_body { with_embedding_text(props, &ir.source, f.line_start, f.line_end, &COMMENTS) } else { props };
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        let container = match (f.local_of, f.owner) {
            (Some(l), _) => function_ids[l],
            (None, Some(o)) => type_ids[o].unwrap_or(file_id),
            (None, None) => file_id,
        };
        graph.add_edge(container, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        function_ids.push(id);
        info.functions.push(id);
    }

    let mut modules: HashMap<String, NodeId> = HashMap::new();
    for import in &model.imports {
        let id = match modules.get(&import.module) {
            Some(id) => *id,
            None => {
                let id = graph
                    .add_node(NodeType::Module, PropertyMap::new().with("name", import.module.clone()).with("is_external", "true"))
                    .map_err(graph_error)?;
                modules.insert(import.module.clone(), id);
                id
            }
        };
        graph.add_edge(file_id, id, EdgeType::Imports, PropertyMap::new()).map_err(graph_error)?;
        info.imports.push(id);
    }

    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<Value>)> = HashMap::new();
    let mut order: Vec<NodeId> = Vec::new();
    for site in &model.sites {
        let caller = site.caller.map(|c| function_ids[c]).unwrap_or(file_id);
        let callee = match (&site.qualifier, site.form) {
            (Some(q), _) => format!("{q}.{}", site.name),
            (None, "self" | "super" | "Self") => format!("{}.{}", site.form, site.name),
            _ => site.name.clone(),
        };
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start_byte), "callee": callee, "rawCallee": site.name,
                              "form": site.form, "labels": site.labels, "trailing": site.trailing, "line": site.line, "column": site.col,
                              "startByte": site.start_byte, "endByte": site.end_byte, "reason": "swift_scope", "isDirect": true,
                              "resolutionStatus": "unresolved"});
        if let Some(q) = &site.qualifier {
            value["qualifier"] = json!(q);
        }
        if let Some(o) = site.owner {
            value["owner"] = json!(o);
        }
        if site.static_context {
            value["staticContext"] = json!(true);
        }
        if let Some((subject, through_self, case, index)) = &site.case_receiver {
            value["caseReceiver"] = json!({"subject": subject, "self": through_self, "case": case, "index": index});
        }
        if let Some(literal) = site.literal {
            value["literal"] = json!(literal);
        }
        if !site.conditions.is_empty() {
            value["conditions"] = json!(site.conditions);
        }
        if site.local {
            value["local"] = json!(true);
        }
        if site.conditional {
            value["conditional"] = json!(true);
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

    // `typealias` declarations as Type nodes, searchable by name. They are added after the call sites and
    // carry no `swift_type`/`swift_function` key (`swift_bindings` reads the aliases from `swift_model` only, as
    // before), so no call or reference can target them.
    for alias in &model.alias_decls {
        let owner = alias.owner.map(|o| &model.types[o]);
        let qualified = match owner {
            Some(t) => format!("{}.{}", t.name, alias.name),
            None => alias.name.clone(),
        };
        let mut props = PropertyMap::new()
            .with("name", alias.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", "swift")
            .with("swift_kind", alias.kind)
            .with("visibility", alias.visibility)
            .with("line_start", alias.line_start as i64)
            .with("line_end", alias.line_end as i64)
            .with("references_tracked", false);
        if let Some(t) = owner {
            props = props.with("parent_class", t.name.clone());
        }
        let props = with_embedding_text(props, &ir.source, alias.line_start, alias.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Type, props).map_err(graph_error)?;
        let container = alias.owner.and_then(|o| type_ids[o]).unwrap_or(file_id);
        graph.add_edge(container, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }
    // enum cases as search-only Variable nodes of their enum (or extension owner), built like the
    // aliases: after the call sites, without `swift_type`/`swift_function`, `references_tracked: false`.
    for case in &model.case_decls {
        let owner = &model.types[case.owner];
        let mut props = PropertyMap::new()
            .with("name", case.name.clone())
            .with("qualified_name", format!("{}.{}", owner.name, case.name))
            .with("path", path.clone())
            .with("language", "swift")
            .with("swift_kind", "case")
            .with("visibility", owner.visibility)
            .with("is_constant", true)
            .with("parent_class", owner.name.clone())
            .with("line_start", case.line_start as i64)
            .with("line_end", case.line_end as i64)
            .with("references_tracked", false);
        props = with_embedding_text(props, &ir.source, case.line_start, case.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Variable, props).map_err(graph_error)?;
        let container = type_ids[case.owner].unwrap_or(file_id);
        graph.add_edge(container, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }
    Ok(info)
}

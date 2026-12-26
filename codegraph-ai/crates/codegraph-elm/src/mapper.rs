// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps the Elm-specific IR to the graph with embedding text,
//   comment syntax and JSON properties, and adds column computation.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Elm model to CodeGraph nodes and edges.
//!
//! the module and its types are Class nodes, values and ports
//! Function nodes (`let` values contained by their value); imports are Imports of the
//! module named; in-file resolved sites become Calls edges, the rest explicit unresolved
//! call sites for the cross-file resolver (`elm_bindings`).

use crate::extractor::ElmIR;
use codegraph::{CodeGraph, EdgeType, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use codegraph_parser_api::{with_embedding_text, CommentSyntax};

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["--"], block: &[("{-", "-}")] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &ElmIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            // The file node carries the module name (as before).
            PropertyMap::new()
                .with("name", model.module.clone().unwrap_or_else(|| ir.module.name.clone()))
                .with("path", ir.module.path.clone())
                .with("language", "elm")
                .with("line_count", ir.module.line_count as i64),
        )
        .map_err(graph_error)?;
    let module_name = model.module.clone().unwrap_or_else(|| ir.module.name.clone());
    let module_id = graph
        .add_node(
            NodeType::Class,
            PropertyMap::new()
                .with("name", module_name.clone())
                .with("qualified_name", module_name.clone())
                .with("path", path.clone())
                .with("language", "elm")
                .with("elm_kind", "module")
                .with("elm_exposing", model.exposes.clone())
                .with("elm_exposing_all", model.exposes_all)
                .with("line_start", 1i64)
                .with("line_end", ir.module.line_count.max(1) as i64),
        )
        .map_err(graph_error)?;
    graph.add_edge(file_id, module_id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;

    let mut ids = Vec::with_capacity(model.decls.len());
    let mut functions = Vec::new();
    let mut classes = vec![module_id];
    for decl in &model.decls {
        let node_type = if decl.is_type() { NodeType::Class } else { NodeType::Function };
        let mut props = PropertyMap::new()
            .with("name", decl.name.clone())
            .with("qualified_name", format!("{module_name}.{}", decl.name))
            .with("path", path.clone())
            .with("language", "elm")
            .with("elm_kind", decl.kind)
            .with("signature", decl.signature.clone())
            .with("visibility", "public")
            .with("line_start", decl.line_start as i64)
            .with("line_end", decl.line_end as i64)
            .with("parent_class", module_name.clone());
        if let Some(params) = decl.params {
            props = props.with("elm_params", params as i64);
        }
        if let Some(complexity) = &decl.complexity {
            props = props
                .with("complexity", complexity.cyclomatic_complexity as i64)
                .with("complexity_grade", complexity.grade().to_string())
                .with("complexity_branches", complexity.branches as i64)
                .with("complexity_loops", complexity.loops as i64)
                .with("complexity_logical_ops", complexity.logical_operators as i64)
                .with("complexity_nesting", complexity.max_nesting_depth as i64)
                .with("complexity_exception_handlers", complexity.exception_handlers as i64);
        }
        let props = if node_type == NodeType::Function { with_embedding_text(props, &ir.source, decl.line_start, decl.line_end, &COMMENTS) } else { props };
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        let parent = decl.parent.map_or(module_id, |p| ids[p]);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        if decl.is_type() {
            classes.push(id);
        } else {
            functions.push(id);
        }
        ids.push(id);
    }

    let mut import_ids = Vec::new();
    for import in &model.imports {
        let target = graph
            .add_node(NodeType::Module, PropertyMap::new().with("name", import.module.clone()).with("is_external", "true").with("language", "elm"))
            .map_err(graph_error)?;
        import_ids.push(target);
        let mut props = PropertyMap::new().with("import_line", import.line as i64).with("elm_open_exposing", import.open);
        if let Some(alias) = &import.alias {
            props = props.with("alias", alias.clone());
        }
        if !import.values.is_empty() {
            props = props.with("elm_exposing", import.values.clone());
        }
        graph.add_edge(module_id, target, EdgeType::Imports, props).map_err(graph_error)?;
    }

    let mut unresolved: HashMap<codegraph::NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    for site in &model.sites {
        let caller = site.caller.map_or(module_id, |c| ids[c]);
        let site_id = format!("{path}:{}:{}", site.line, site.start_byte);
        let callee = match &site.module {
            Some(module) => format!("{module}.{}", site.name),
            None => site.name.clone(),
        };
        match site.resolution {
            Ok(target) => {
                let mut props = PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", "elm_module_scope_v1")
                    .with("resolved_by", "elm_module_scope")
                    .with("is_direct", "true")
                    .with("call_site_callee", site.name.clone())
                    .with("call_site_arity", site.arity as i64)
                    .with("call_site_id", site_id)
                    .with("call_site_line", site.line as i64)
                    .with("call_site_column", column(&ir.source, site.start_byte) as i64)
                    .with("call_site_start_byte", site.start_byte as i64)
                    .with("call_site_end_byte", site.end_byte as i64);
                if let Some(module) = &site.module {
                    props = props.with("call_site_module", module.clone());
                }
                if site.reference {
                    props = props.with("call_form", "reference");
                }
                graph.add_edge(caller, ids[target], EdgeType::Calls, props).map_err(graph_error)?;
            }
            Err(reason) => {
                let mut value = json!({"callSiteId": site_id, "callee": callee, "rawCallee": site.name, "qualifier": site.qualifier,
                                  "module": site.module, "arity": site.arity, "line": site.line, "column": column(&ir.source, site.start_byte), "startByte": site.start_byte,
                                  "endByte": site.end_byte, "reason": reason, "isDirect": true, "resolutionStatus": "unresolved"});
                if !site.candidates.is_empty() {
                    value["moduleCandidates"] = json!(site.candidates);
                }
                if reason == "imported_or_parameter" && !site.open.is_empty() {
                    value["openModules"] = json!(site.open);
                }
                if site.reference {
                    value["callForm"] = json!("reference");
                }
                let entry = unresolved.entry(caller).or_default();
                if !entry.0.contains(&callee) {
                    entry.0.push(callee.clone());
                }
                entry.1.push(value);
            }
        }
    }
    for (caller, (names, sites)) in unresolved {
        let node = graph.get_node(caller).map_err(graph_error)?;
        let props = node
            .properties
            .clone()
            .with("unresolved_call_sites", serde_json::to_string(&sites).unwrap())
            .with("unresolved_calls", names);
        graph.update_node_properties(caller, props).map_err(graph_error)?;
    }

    Ok(FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions,
        classes,
        traits: Vec::new(),
        imports: import_ids,
        parse_time: Duration::ZERO,
        line_count: ir.module.line_count,
        byte_count: 0,
    })
}

/// the column (from 0) of a byte of the source.
fn column(source: &str, byte: usize) -> usize {
    let byte = byte.min(source.len());
    byte - source.as_bytes()[..byte].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1)
}

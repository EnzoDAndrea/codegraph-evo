// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps the Erlang-specific IR to the graph with embedding text,
//   comment syntax and JSON properties, and adds column computation.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Erlang model to CodeGraph nodes and edges.
//!
//! the file node carries the module name; functions (per name and
//! arity) are Function nodes, records Class nodes, behaviours Interface nodes the file
//! implements; imports and includes are Imports; in-file resolved sites become Calls
//! edges, the rest explicit unresolved call sites for `erlang_bindings`.

use crate::extractor::ErlangIR;
use codegraph::{CodeGraph, EdgeType, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use codegraph_parser_api::{with_embedding_text, CommentSyntax};

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["%", "-spec"], block: &[] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &ErlangIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let module_name = ir.module.name.clone();
    let mut file_props = PropertyMap::new()
        .with("name", module_name.clone())
        .with("path", ir.module.path.clone())
        .with("language", "erlang")
        .with("line_count", ir.module.line_count as i64);
    if let Some(module) = &model.module {
        file_props = file_props.with("erlang_module", module.clone());
    }
    let file_id = graph.add_node(NodeType::CodeFile, file_props).map_err(graph_error)?;

    let mut function_ids = Vec::with_capacity(model.functions.len());
    for f in &model.functions {
        let mut props = PropertyMap::new()
            .with("name", f.name.clone())
            .with("qualified_name", format!("{module_name}:{}/{}", f.name, f.arity))
            .with("path", path.clone())
            .with("language", "erlang")
            .with("erlang_arity", f.arity as i64)
            .with("erlang_clauses", f.clauses as i64)
            .with("signature", f.signature.clone())
            .with("visibility", if f.exported { "public" } else { "private" })
            .with("line_start", f.line_start as i64)
            .with("line_end", f.line_end as i64)
            .with("is_async", false)
            .with("is_static", false)
            .with("is_abstract", false);
        if let Some(c) = &f.complexity {
            props = props
                .with("complexity", c.cyclomatic_complexity as i64)
                .with("complexity_grade", c.grade().to_string())
                .with("complexity_branches", c.branches as i64)
                .with("complexity_loops", c.loops as i64)
                .with("complexity_logical_ops", c.logical_operators as i64)
                .with("complexity_nesting", c.max_nesting_depth as i64)
                .with("complexity_exception_handlers", c.exception_handlers as i64)
                .with("complexity_early_returns", c.early_returns as i64);
        }
        let props = with_embedding_text(props, &ir.source, f.line_start, f.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        function_ids.push(id);
    }

    let mut class_ids = Vec::new();
    for r in &model.records {
        let props = PropertyMap::new()
            .with("name", r.name.clone())
            .with("path", path.clone())
            .with("language", "erlang")
            .with("erlang_kind", "record")
            .with("visibility", "public")
            .with("line_start", r.line_start as i64)
            .with("line_end", r.line_end as i64);
        let id = graph.add_node(NodeType::Class, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        class_ids.push(id);
    }

    let mut trait_ids = Vec::new();
    for behaviour in &model.behaviours {
        let props = PropertyMap::new().with("name", behaviour.clone()).with("language", "erlang").with("line_start", 0i64).with("line_end", 0i64);
        let id = graph.add_node(NodeType::Interface, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Implements, PropertyMap::new()).map_err(graph_error)?;
        trait_ids.push(id);
    }

    // the macros, read by `erlang_bindings` in every file that includes this one
    if !model.defines.is_empty() {
        let props = graph.get_node(file_id).map_err(graph_error)?.properties.clone().with("erlang_defines", serde_json::to_string(&model.defines).unwrap());
        graph.update_node_properties(file_id, props).map_err(graph_error)?;
    }

    let mut import_ids = Vec::new();
    for d in model.directives.iter().filter(|d| d.kind != "behaviour") {
        let target = graph
            .add_node(NodeType::Module, PropertyMap::new().with("name", d.target.clone()).with("is_external", "true").with("language", "erlang"))
            .map_err(graph_error)?;
        let mut props = PropertyMap::new().with("erlang_directive", d.kind).with("import_line", d.line as i64);
        if !d.functions.is_empty() {
            props = props.with("erlang_functions", d.functions.iter().map(|(n, a)| format!("{n}/{a}")).collect::<Vec<_>>());
        }
        graph.add_edge(file_id, target, EdgeType::Imports, props).map_err(graph_error)?;
        import_ids.push(target);
    }

    let mut unresolved: HashMap<codegraph::NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    for site in &model.sites {
        let caller = function_ids[site.caller];
        let site_id = format!("{path}:{}:{}", site.line, site.start_byte);
        let callee = match &site.module {
            Some(module) => format!("{module}:{}", site.name),
            None => site.name.clone(),
        };
        match site.resolution {
            Ok(target) => {
                let mut props = PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", "erlang_module_scope_v1")
                    .with("resolved_by", "erlang_module_scope")
                    .with("is_direct", "true")
                    .with("call_site_kind", site.kind)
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
                graph.add_edge(caller, function_ids[target], EdgeType::Calls, props).map_err(graph_error)?;
            }
            Err(reason) => {
                let value = json!({"callSiteId": site_id, "callee": callee, "rawCallee": site.name, "module": site.module,
                                  "arity": site.arity, "kind": site.kind, "line": site.line, "column": column(&ir.source, site.start_byte), "startByte": site.start_byte,
                                  "endByte": site.end_byte, "reason": reason, "isDirect": true, "resolutionStatus": "unresolved"});
                let entry = unresolved.entry(caller).or_default();
                if !entry.0.contains(&callee) {
                    entry.0.push(callee.clone());
                }
                entry.1.push(value);
            }
        }
    }
    for (index, id) in function_ids.iter().enumerate() {
        let calls: Vec<_> = model.macro_calls.iter().filter(|c| c.0 == index).map(|(_, name, arity, line, start, end)| json!([name, arity, line, start, end])).collect();
        if !calls.is_empty() {
            let props = graph.get_node(*id).map_err(graph_error)?.properties.clone().with("erlang_macro_calls", serde_json::to_string(&calls).unwrap());
            graph.update_node_properties(*id, props).map_err(graph_error)?;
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

    // types (`-type`/`-opaque`/`-nominal`) and behaviour callbacks (`-callback`), searchable by
    // name. Added after every in-file resolution and outside `function_ids`; `erlang_bindings` skips
    // `is_signature`, so no call targets them.
    for declaration in &model.declarations {
        let (node_type, qualified) = if declaration.is_type() {
            (NodeType::Type, format!("{module_name}:{}", declaration.name))
        } else {
            (NodeType::Function, format!("{module_name}:{}/{}", declaration.name, declaration.arity))
        };
        // A callback is part of the behaviour's interface; a type is public when `-export_type` lists it.
        let public = !declaration.is_type()
            || model.exported_types.iter().any(|(n, a)| *n == declaration.name && *a == declaration.arity);
        let mut props = PropertyMap::new()
            .with("name", declaration.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", "erlang")
            .with("erlang_kind", declaration.kind)
            .with("erlang_arity", declaration.arity as i64)
            .with("signature", declaration.signature.clone())
            .with("visibility", if public { "public" } else { "private" })
            .with("line_start", declaration.line_start as i64)
            .with("line_end", declaration.line_end as i64)
            .with("references_tracked", false);
        if node_type == NodeType::Function {
            props = props.with("is_signature", true);
        }
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    Ok(FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions: function_ids,
        classes: class_ids,
        traits: trait_ids,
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

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper to build graph nodes from the Zig model:
//   containers as Class nodes, functions and tests as Function nodes, @import modules, and unresolved call sites.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Zig model to CodeGraph nodes and edges.
//!
//! containers (named by the `const` they initialize; an anonymous one by
//! the function it is in) are Class nodes, functions and tests Function nodes owned by their
//! container (or the file, Zig's root struct); `@import` strings are imported modules. The
//! containers, functions, declarations and imports of the file are kept on the CodeFile for
//! `zig_bindings`; every call is an unresolved site of the function around it, else of the
//! container, else of the file.

use crate::extractor::ZigIR;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{with_embedding_text, CommentSyntax, FileInfo, ParserError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["///", "//"], block: &[] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &ZigIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let m = &ir.model;
    let file_name = ir.module.name.clone();
    // qualified names: the file, then the container chain
    let mut qualified: Vec<String> = Vec::with_capacity(m.containers.len());
    for (i, c) in m.containers.iter().enumerate() {
        let owner_fn = m.funcs.iter().rev().find(|f| f.container == c.parent && f.start_line <= c.start_line && c.end_line <= f.end_line && f.kind == "fn");
        // an anonymous container returned by a function is the type `f(…)` builds
        let name = c.name.clone().or_else(|| owner_fn.map(|f| format!("{}()", f.name))).unwrap_or_else(|| format!("anonymous_{i}"));
        let parent = c.parent.map(|p| qualified[p].clone()).unwrap_or_else(|| file_name.clone());
        qualified.push(format!("{parent}.{name}"));
    }
    let containers: Vec<Value> = m.containers.iter().map(|c| json!({"name": c.name, "parent": c.parent, "kind": c.kind, "lines": [c.start_line, c.end_line]})).collect();
    let funcs: Vec<Value> = m
        .funcs
        .iter()
        .map(|f| {
            let mut value = json!({"name": f.name, "kind": f.kind, "container": f.container, "params": f.params.iter().map(|p| json!([p.name, p.ty])).collect::<Vec<_>>(), "locals": f.locals});
            // return type and local initializers, read by `zig_bindings`
            if !f.ret.is_empty() {
                value["ret"] = json!(f.ret);
            }
            if f.ret.trim() == "type" {
                value["lines"] = json!([f.start_line, f.end_line]);
            }
            if f.bindings.iter().any(|(_, init)| !init.is_empty()) {
                value["bindings"] = json!(f.bindings);
            }
            value
        })
        .collect();
    let decls: Vec<Value> = m.decls.iter().map(|d| json!({"name": d.name, "container": d.container, "value": d.value})).collect();
    let props = PropertyMap::new()
        .with("name", file_name.clone())
        .with("path", path.clone())
        .with("language", "zig")
        .with("line_count", ir.module.line_count as i64)
        .with("zig_model", {
            let mut model = json!({"containers": containers, "funcs": funcs, "decls": decls});
            // declared container fields, read by `zig_bindings`
            if !m.fields.is_empty() {
                model["fields"] = json!(m.fields.iter().map(|f| json!([f.container, f.name, f.ty])).collect::<Vec<_>>());
            }
            model.to_string()
        });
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

    let mut container_ids: Vec<NodeId> = Vec::with_capacity(m.containers.len());
    for (index, c) in m.containers.iter().enumerate() {
        let name = qualified[index].rsplit('.').next().unwrap_or("").to_owned();
        let props = PropertyMap::new()
            .with("name", name)
            .with("qualified_name", qualified[index].clone())
            .with("path", path.clone())
            .with("language", "zig")
            .with("zig_container", index as i64)
            .with("zig_kind", c.kind.clone())
            .with("visibility", "public")
            .with("is_abstract", false)
            .with("line_start", c.start_line as i64)
            .with("line_end", c.end_line as i64);
        let props = with_embedding_text(props, &ir.source, c.start_line, c.end_line, &COMMENTS);
        let id = graph.add_node(NodeType::Class, props).map_err(graph_error)?;
        let owner = c.parent.map(|p| container_ids[p]).unwrap_or(file_id);
        graph.add_edge(owner, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        info.classes.push(id);
        container_ids.push(id);
    }

    let mut func_ids: Vec<NodeId> = Vec::with_capacity(m.funcs.len());
    for (index, f) in m.funcs.iter().enumerate() {
        let parent = f.container.map(|c| qualified[c].clone()).unwrap_or_else(|| file_name.clone());
        let name = if f.kind == "test" { format!("test \"{}\"", f.name) } else { f.name.clone() };
        let mut props = PropertyMap::new()
            .with("name", name.clone())
            .with("qualified_name", format!("{parent}.{name}"))
            .with("path", path.clone())
            .with("language", "zig")
            .with("zig_func", index as i64)
            .with("signature", f.signature.clone())
            .with("visibility", if f.is_pub { "public" } else { "private" })
            .with("is_async", false)
            .with("is_static", false)
            .with("is_abstract", false)
            .with("is_test", f.kind == "test")
            .with("line_start", f.start_line as i64)
            .with("line_end", f.end_line as i64)
            .with("complexity", f.complexity.cyclomatic_complexity as i64)
            .with("complexity_grade", f.complexity.grade().to_string())
            .with("complexity_branches", f.complexity.branches as i64)
            .with("complexity_loops", f.complexity.loops as i64)
            .with("complexity_logical_ops", f.complexity.logical_operators as i64)
            .with("complexity_nesting", f.complexity.max_nesting_depth as i64)
            .with("complexity_exceptions", f.complexity.exception_handlers as i64)
            .with("complexity_early_returns", f.complexity.early_returns as i64);
        if !f.params.is_empty() {
            props = props.with("parameters", f.params.iter().map(|p| p.name.clone()).collect::<Vec<_>>());
        }
        if let Some(c) = f.container {
            props = props.with("parent_class", qualified[c].rsplit('.').next().unwrap_or("").to_owned());
        }
        let props = with_embedding_text(props, &ir.source, f.start_line, f.end_line, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        let owner = f.container.map(|c| container_ids[c]).unwrap_or(file_id);
        graph.add_edge(owner, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        func_ids.push(id);
        info.functions.push(id);
    }

    // `const E = error{…};` as a Type node of its container, searchable, never a call target
    for t in &m.types {
        let parent = t.container.map(|c| qualified[c].clone()).unwrap_or_else(|| file_name.clone());
        let props = PropertyMap::new()
            .with("name", t.name.clone())
            .with("qualified_name", format!("{parent}.{}", t.name))
            .with("path", path.clone())
            .with("language", "zig")
            .with("zig_kind", t.kind.clone())
            .with("references_tracked", false)
            .with("line_start", t.start_line as i64)
            .with("line_end", t.end_line as i64);
        let props = with_embedding_text(props, &ir.source, t.start_line, t.end_line, &COMMENTS);
        let id = graph.add_node(NodeType::Type, props).map_err(graph_error)?;
        let owner = t.container.map(|c| container_ids[c]).unwrap_or(file_id);
        graph.add_edge(owner, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    let mut modules: HashMap<String, NodeId> = HashMap::new();
    for imp in &m.imports {
        let id = match modules.get(&imp.name) {
            Some(id) => *id,
            None => {
                let id = graph
                    .add_node(NodeType::Module, PropertyMap::new().with("name", imp.name.clone()).with("is_external", "true").with("zig_import", "import"))
                    .map_err(graph_error)?;
                modules.insert(imp.name.clone(), id);
                id
            }
        };
        graph.add_edge(file_id, id, EdgeType::Imports, PropertyMap::new()).map_err(graph_error)?;
        info.imports.push(id);
    }

    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<Value>)> = HashMap::new();
    let mut order: Vec<NodeId> = Vec::new();
    let mut values: HashMap<NodeId, Vec<Value>> = HashMap::new();
    let starts: Vec<usize> = std::iter::once(0).chain(ir.source.match_indices('\n').map(|(i, _)| i + 1)).collect();
    for call in &m.calls {
        let caller = call.func.map(|f| func_ids[f]).or(call.container.map(|c| container_ids[c])).unwrap_or(file_id);
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", call.line, call.col), "callee": call.callee, "rawCallee": call.callee,
                           "container": call.container, "func": call.func, "args": call.args, "line": call.line, "column": call.col,
                           "reason": "zig_scope", "isDirect": true, "resolutionStatus": "unresolved"});
        let at = starts.get(call.line - 1).map(|s| s + call.col.saturating_sub(1)).filter(|s| ir.source.get(*s..).is_some_and(|t| t.starts_with(&call.callee)));
        if let Some(at) = at {
            value["startByte"] = json!(at);
            value["endByte"] = json!(at + call.callee.len());
        }
        if call.value {
            value["callSiteId"] = json!(format!("{}:value", value["callSiteId"].as_str().unwrap_or("")));
            values.entry(caller).or_default().push(value);
            continue;
        }
        let entry = unresolved.entry(caller).or_insert_with(|| {
            order.push(caller);
            Default::default()
        });
        if !entry.0.contains(&call.callee) {
            entry.0.push(call.callee.clone());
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
        let props = node.properties.clone().with("unresolved_call_sites", serde_json::to_string(sites).unwrap()).with("unresolved_calls", names.clone());
        graph.update_node_properties(caller, props).map_err(graph_error)?;
    }
    Ok(info)
}

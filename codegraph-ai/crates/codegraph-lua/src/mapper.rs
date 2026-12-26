// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper to store the Lua model on the file node,
//   create Function nodes for named functions, and emit require imports and unresolved call sites.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Lua facts to CodeGraph nodes and edges.
//!
//! the file node carries the facts (`lua_model`: functions, locals,
//! writes, returned value, escapes; calls go to their callers); named functions are
//! Function nodes with their index `lua_function`; every `require("m")` is an Imports edge
//! to an external Module node. Calls are explicit unresolved call sites of the innermost
//! named function (or the file), resolved across files by the server's `lua_bindings`

use crate::extractor::LuaIR;
use crate::model::Init;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &LuaIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let mut facts = model.clone();
    facts.calls.clear();
    let mut file_props = PropertyMap::new()
        .with("name", ir.module.name.clone())
        .with("path", path.clone())
        .with("language", "lua")
        .with("line_count", ir.module.line_count as i64)
        .with("lua_model", serde_json::to_string(&facts).unwrap());
    if model.syntax_error {
        file_props = file_props.with("lua_syntax_error", true);
    }
    let file_id = graph.add_node(NodeType::CodeFile, file_props).map_err(graph_error)?;

    let mut nodes: Vec<Option<NodeId>> = Vec::with_capacity(model.functions.len());
    let mut functions = Vec::new();
    for (i, f) in model.functions.iter().enumerate() {
        let Some(p) = &ir.props[i] else {
            nodes.push(None);
            continue;
        };
        let mut props = PropertyMap::new()
            .with("name", p.name.clone())
            // the Lua path, never `path:line:name`; `lua_function` is the identity the resolver reads
            .with("qualified_name", p.qualified.clone())
            .with("path", path.clone())
            .with("language", "lua")
            .with("lua_function", i as i64)
            .with("signature", p.signature.clone())
            .with("visibility", if p.local { "private" } else { "public" })
            .with("line_start", f.line as i64)
            .with("line_end", p.line_end as i64)
            .with("parameters", p.parameters.clone());
        if let Some(doc) = &p.doc {
            props = props.with("doc", doc.clone());
        }
        if let Some(c) = &p.complexity {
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
        if let Some(b) = &p.body_prefix {
            props = props.with("body_prefix", b.clone());
        }
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        nodes.push(Some(id));
        functions.push(id);
    }

    let mut imports = Vec::new();
    let mut modules: HashMap<String, NodeId> = HashMap::new();
    for l in &model.locals {
        if let Init::Require { module } = &l.init {
            let id = match modules.get(module) {
                Some(id) => *id,
                None => {
                    let id = graph
                        .add_node(NodeType::Module, PropertyMap::new().with("name", module.clone()).with("is_external", "true"))
                        .map_err(graph_error)?;
                    modules.insert(module.clone(), id);
                    id
                }
            };
            imports.push(id);
            graph.add_edge(file_id, id, EdgeType::Imports, PropertyMap::new().with("alias", l.name.clone())).map_err(graph_error)?;
        }
    }

    // a literal `require("m")` that initializes no local is an import too
    for module in &model.requires {
        if model.locals.iter().any(|l| matches!(&l.init, Init::Require { module: m } if m == module)) || modules.contains_key(module) {
            continue;
        }
        let id = graph
            .add_node(NodeType::Module, PropertyMap::new().with("name", module.clone()).with("is_external", "true"))
            .map_err(graph_error)?;
        modules.insert(module.clone(), id);
        imports.push(id);
        graph.add_edge(file_id, id, EdgeType::Imports, PropertyMap::new()).map_err(graph_error)?;
    }

    // class tables are Class nodes (`lua_class_index` is their identity for the resolver)
    let mut classes = Vec::new();
    for (i, c) in model.classes.iter().enumerate() {
        let props = PropertyMap::new()
            .with("name", c.name.clone())
            .with("qualified_name", c.name.clone())
            .with("path", path.clone())
            .with("language", "lua")
            .with("lua_class", c.kind.clone())
            .with("lua_class_index", i as i64)
            .with("visibility", if c.pos.is_some() { "private" } else { "public" })
            .with("line_start", c.line as i64)
            .with("line_end", c.end_line as i64);
        let id = graph.add_node(NodeType::Class, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        classes.push(id);
    }

    // Calls belong to the innermost named function containing them.
    let parent_of = |i: usize| -> Option<usize> {
        let span = model.functions[i].span;
        model.functions.iter().enumerate().filter(|(j, g)| *j != i && g.span.0 <= span.0 && span.1 <= g.span.1).max_by_key(|(_, g)| g.span.0).map(|(j, _)| j)
    };
    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    let mut order = Vec::new();
    let mut values: HashMap<NodeId, Vec<serde_json::Value>> = HashMap::new();
    for call in &model.calls {
        let mut c = call.caller;
        while let Some(i) = c {
            if nodes[i].is_some() {
                break;
            }
            c = parent_of(i);
        }
        let caller = c.and_then(|i| nodes[i]).unwrap_or(file_id);
        let name = match (&call.callee, &call.method) {
            (_, Some(m)) => m.clone(),
            (Some(p), None) => p.keys.last().cloned().unwrap_or_else(|| match &p.base {
                crate::model::Base::Global(g) => g.clone(),
                crate::model::Base::Local(pos) => model.locals.iter().find(|l| l.pos == *pos).map(|l| l.name.clone()).unwrap_or_default(),
            }),
            (None, None) => String::new(),
        };
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", call.line, call.span.0), "callee": name, "kind": call.kind,
                          "lua_call": call, "line": call.line, "column": column(&ir.source, call.span.0), "startByte": call.span.0, "endByte": call.span.1,
                          "reason": "lua_scope", "isDirect": true, "resolutionStatus": "unresolved"});
        if call.kind == "value" {
            value["callSiteId"] = json!(format!("{}:value", value["callSiteId"].as_str().unwrap_or("")));
            values.entry(caller).or_default().push(value);
            continue;
        }
        let entry = unresolved.entry(caller).or_insert_with(|| {
            order.push(caller);
            Default::default()
        });
        if !entry.0.contains(&name) {
            entry.0.push(name);
        }
        entry.1.push(value);
    }
    // the functions named as values, no calls
    for (caller, list) in values {
        let props = graph.get_node(caller).map_err(graph_error)?.properties.clone().with("function_value_sites", serde_json::to_string(&list).unwrap());
        graph.update_node_properties(caller, props).map_err(graph_error)?;
    }
    for caller in order {
        let (names, sites) = unresolved.remove(&caller).unwrap();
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
        imports,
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

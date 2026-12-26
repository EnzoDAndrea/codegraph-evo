// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper to build graph nodes from the Julia model:
//   files and modules as Class nodes, types as Class nodes, methods and macros as Function nodes, and unresolved call
//   sites.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Julia model to CodeGraph nodes and edges.
//!
//! the file is a Class node (`julia_kind file`, the root context, with
//! the model tables in `julia_model`), each `module` a nested Class (`julia_kind module`),
//! types Class nodes (`struct`/`abstract`/`primitive`/`enum`), methods, macros and
//! callables Function nodes; every node of a definition carries its index `julia_def`.
//! Sites are explicit unresolved call sites of their caller: local names are
//! `local_variable`/`property`, global ones `module_scope`, resolved across files by the
//! server's `julia_bindings`.

use crate::extractor::JuliaIR;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use codegraph_parser_api::{with_embedding_text, CommentSyntax};

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["#"], block: &[("\"\"\"", "\"\"\""), ("#=", "=#")] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

/// the dotted path of a definition: the qualifier as written (`Base.show`) when it extends another
/// module's function, else the enclosing module path (`M.f`); never the file path or the line.
fn qualified_name(ctx_paths: &[Vec<String>], d: &crate::model::Def, name: &str) -> String {
    let mut parts = match &d.qual {
        Some(q) => q.clone(),
        None => ctx_paths.get(d.ctx).cloned().unwrap_or_default(),
    };
    parts.push(name.to_string());
    parts.join(".")
}

/// `annotation_uses` (`@name`, `qualified` when written with a
/// module path) and `julia_wrapper`, the outermost unknown macro whose only argument is the definition.
fn with_annotations(mut props: PropertyMap, model: &crate::model::Model, d: &crate::model::Def, element: &str) -> PropertyMap {
    if !d.annotations.is_empty() {
        let uses: Vec<serde_json::Value> = d
            .annotations
            .iter()
            .map(|p| {
                let mut u = json!({"element": element, "annotation": p.last().cloned().unwrap_or_default()});
                if p.len() > 1 {
                    u["qualified"] = p.join(".").into();
                }
                u
            })
            .collect();
        props = props.with("annotation_uses", serde_json::to_string(&uses).unwrap());
    }
    if let Some(w) = d.wrappers.iter().filter_map(|&k| model.opaque.get(k)?.wrapper.as_ref()).last() {
        props = props.with("julia_wrapper", w.last().cloned().unwrap_or_default());
    }
    props
}

pub(crate) fn ir_to_graph(ir: &JuliaIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                .with("path", path.clone())
                .with("language", "julia")
                .with("line_count", ir.module.line_count as i64),
        )
        .map_err(graph_error)?;
    let mut tables = model.clone();
    tables.sites.clear();
    let holder = graph
        .add_node(
            NodeType::Class,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                // never the path; the file context belongs to the module that includes it.
                .with("qualified_name", ir.module.name.clone())
                .with("path", path.clone())
                .with("language", "julia")
                .with("julia_kind", "file")
                .with("julia_ctx", 0i64)
                .with("julia_model", serde_json::to_string(&tables).unwrap())
                .with("line_start", 1i64)
                .with("line_end", ir.module.line_count.max(1) as i64),
        )
        .map_err(graph_error)?;
    graph.add_edge(file_id, holder, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;

    let mut classes = vec![holder];
    let mut ctx_nodes = vec![holder];
    // the dotted module path of each context (the file context is the empty path).
    let mut ctx_paths: Vec<Vec<String>> = vec![Vec::new()];
    for (c, ctx) in model.contexts.iter().enumerate().skip(1) {
        let name = ctx.name.clone().unwrap_or_default();
        let mut dotted = ctx.parent.and_then(|p| ctx_paths.get(p).cloned()).unwrap_or_default();
        dotted.push(name.clone());
        let qualified = dotted.join(".");
        ctx_paths.push(dotted);
        let id = graph
            .add_node(
                NodeType::Class,
                PropertyMap::new()
                    .with("name", name.clone())
                    .with("qualified_name", qualified)
                    .with("path", path.clone())
                    .with("language", "julia")
                    .with("julia_kind", "module")
                    .with("julia_ctx", c as i64)
                    .with("julia_bare", ctx.bare)
                    .with("line_start", ctx.line as i64)
                    .with("line_end", ir.line_of(ctx.end.saturating_sub(1)) as i64),
            )
            .map_err(graph_error)?;
        let parent = ctx_nodes[ctx.parent.unwrap_or(0)];
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        ctx_nodes.push(id);
        classes.push(id);
    }

    let mut functions = Vec::new();
    let mut def_nodes: HashMap<usize, NodeId> = HashMap::new();
    for (i, d) in model.defs.iter().enumerate() {
        let (node_type, kind) = match d.kind.as_str() {
            "method" | "macro" | "callable" | "local" => (NodeType::Function, d.kind.clone()),
            "type" => (NodeType::Class, d.tkind.clone().unwrap_or_default()),
            // `function f end` (`macro m end`): a declaration, added after the definitions below.
            _ => continue,
        };
        let name = d.name.clone().unwrap_or_else(|| "(callable)".to_string());
        let dotted = qualified_name(&ctx_paths, d, &name);
        let first_line = ir.source.get(d.start..d.end).and_then(|t| t.lines().next()).unwrap_or("").trim().to_string();
        let mut props = PropertyMap::new()
            .with("name", name.clone())
            .with("qualified_name", dotted)
            .with("path", path.clone())
            .with("language", "julia")
            .with("julia_kind", kind)
            .with("julia_def", i as i64)
            .with("julia_ctx", d.ctx as i64)
            .with("signature", first_line)
            .with("visibility", "public")
            .with("line_start", d.line as i64)
            .with("line_end", ir.line_of(d.end.saturating_sub(1)) as i64);
        if let Some(q) = &d.qual {
            props = props.with("julia_qualifier", q.join("."));
        }
        props = with_annotations(props, model, d, if node_type == NodeType::Function { "function" } else { "type" });
        let props = if node_type == NodeType::Function { with_embedding_text(props, &ir.source, d.line, ir.line_of(d.end.saturating_sub(1)), &COMMENTS) } else { props };
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        graph.add_edge(ctx_nodes[d.ctx], id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        def_nodes.insert(i, id);
        if node_type == NodeType::Function {
            functions.push(id);
        } else {
            classes.push(id);
        }
    }

    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    let mut order = Vec::new();
    let mut values: HashMap<NodeId, Vec<serde_json::Value>> = HashMap::new();
    for site in &model.sites {
        let caller = match site.caller {
            Some(c) => def_nodes[&c],
            None => ctx_nodes[site.ctx],
        };
        let reason = match site.scope.as_str() {
            "local" if site.local_def.is_some() && site.via.is_empty() => "module_scope",
            "local" => "local_variable",
            "property" => "property",
            _ => "module_scope",
        };
        let callee = site.callee.join(".");
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start), "callee": callee, "julia_callee": site.callee,
                          "kind": site.kind, "ctx": site.ctx, "line": site.line, "column": column(&ir.source, site.start), "startByte": site.start, "endByte": site.end,
                          "reason": reason, "isDirect": true, "resolutionStatus": "unresolved"});
        if let Some(def) = site.local_def {
            value["julia_local_def"] = json!(def);
        }
        if site.args.as_ref().is_some_and(|a| !a.is_empty()) || site.kind == "call" && site.args.is_some() {
            value["julia_args"] = json!(site.args);
        }
        if !site.via.is_empty() {
            value["julia_via"] = json!(site.via);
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
        let (names, sites) = unresolved.remove(&caller).unwrap();
        let node = graph.get_node(caller).map_err(graph_error)?;
        let props = node
            .properties
            .clone()
            .with("unresolved_call_sites", serde_json::to_string(&sites).unwrap())
            .with("unresolved_calls", names);
        graph.update_node_properties(caller, props).map_err(graph_error)?;
    }

    // generic function declarations without methods (`function f end`, `macro m end`), searchable by
    // name. Added after the sites, outside `def_nodes`; `julia_bindings` resolves to methods and types only and
    // skips `is_signature`, so no call targets them.
    for (i, d) in model.defs.iter().enumerate().filter(|(_, d)| d.kind == "decl") {
        let Some(name) = d.name.clone() else { continue };
        let first_line = ir.source.get(d.start..d.end).and_then(|t| t.lines().next()).unwrap_or("").trim().to_string();
        let mut props = PropertyMap::new()
            .with("name", name.clone())
            .with("qualified_name", qualified_name(&ctx_paths, d, &name))
            .with("path", path.clone())
            .with("language", "julia")
            .with("julia_kind", "decl")
            .with("julia_def", i as i64)
            .with("julia_ctx", d.ctx as i64)
            .with("signature", first_line)
            .with("visibility", "public")
            .with("line_start", d.line as i64)
            .with("line_end", ir.line_of(d.end.saturating_sub(1)) as i64)
            .with("is_signature", true)
            .with("references_tracked", false);
        if let Some(q) = &d.qual {
            props = props.with("julia_qualifier", q.join("."));
        }
        props = with_annotations(props, model, d, "function");
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        graph.add_edge(ctx_nodes[d.ctx], id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    // `using`/`import` as Imports edges of the file to a Module node named by the module path as
    // written (`Revise.JuliaInterpreter`, `.Sub`); the bindings stay `julia_bindings`' (no symbol edges here).
    let mut imports = Vec::new();
    let mut modules: HashMap<String, NodeId> = HashMap::new();
    for import in &model.imports {
        if import.module.names.is_empty() {
            continue;
        }
        let name = format!("{}{}", ".".repeat(import.module.dots), import.module.names.join("."));
        if modules.contains_key(&name) {
            continue;
        }
        let id = graph
            .add_node(
                NodeType::Module,
                PropertyMap::new().with("name", name.clone()).with("language", "julia").with("julia_import", import.kind.clone()),
            )
            .map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Imports, PropertyMap::new().with("julia_import", import.kind.clone())).map_err(graph_error)?;
        modules.insert(name, id);
        imports.push(id);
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

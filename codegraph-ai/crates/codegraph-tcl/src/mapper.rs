// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper to build graph nodes from the Tcl model:
//   namespaces as Class nodes, procedures as Function nodes, source/package imports and unresolved call sites, keeping
//   SDC/EDA properties.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Tcl model to CodeGraph nodes and edges.
//!
//! `namespace eval` blocks are Class nodes (the qualified namespace) and
//! procedures Function nodes (name as written after the last `::`, qualified name, the
//! namespace block around the definition as owner); `source` paths and required packages are
//! imported modules. The procedures, namespaces and dynamic names of the file are kept on the
//! CodeFile for `tcl_bindings`; every site is an unresolved call site of its caller (the
//! procedure around it, else the file).

use crate::extractor::{TclExtraData, TclIR};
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

pub(crate) fn ir_to_graph(ir: &TclIR, extra: &TclExtraData, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let mut props = PropertyMap::new()
        .with("name", ir.module.name.clone())
        .with("path", path.clone())
        .with("language", "tcl")
        .with("line_count", ir.module.line_count as i64)
        .with("tcl_model", json!({"namespaces": model.namespaces, "procs": model.procs, "dynamic": model.dynamic, "shadowing": model.shadowing, "imports": model.imports, "exports": model.exports, "classes": model.classes, "objects": model.objects}).to_string());
    // SDC constraints and EDA design files of the file
    let lists: [(&str, Value); 6] = [
        ("sdc_clocks", json!(extra.sdc.clocks)),
        ("sdc_io_delays", json!(extra.sdc.io_delays)),
        ("sdc_timing_exceptions", json!(extra.sdc.timing_exceptions)),
        ("eda_design_reads", json!(extra.eda.design_reads)),
        ("eda_design_writes", json!(extra.eda.design_writes)),
        ("eda_registered_commands", json!(extra.eda.registered_commands)),
    ];
    for (key, value) in lists {
        if value.as_array().is_some_and(|a| !a.is_empty()) {
            props = props.with(key, value.to_string());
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

    let mut namespace_ids = Vec::with_capacity(model.namespaces.len());
    for (index, n) in model.namespaces.iter().enumerate() {
        let props = PropertyMap::new()
            .with("name", n.name.trim_start_matches("::").to_owned())
            .with("qualified_name", n.name.clone())
            .with("path", path.clone())
            .with("language", "tcl")
            .with("tcl_namespace", index as i64)
            .with("visibility", "public")
            .with("is_abstract", false)
            .with("line_start", n.line_start as i64)
            .with("line_end", n.line_end as i64);
        let props = with_embedding_text(props, &ir.source, n.line_start, n.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Class, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        info.classes.push(id);
        namespace_ids.push(id);
    }

    let mut proc_ids = Vec::with_capacity(model.procs.len());
    for (index, p) in model.procs.iter().enumerate() {
        let short = p.name.rsplit("::").next().unwrap_or("").to_owned();
        let mut props = PropertyMap::new()
            .with("name", short)
            .with("qualified_name", p.name.clone())
            .with("path", path.clone())
            .with("language", "tcl")
            .with("tcl_proc", index as i64)
            .with("signature", p.signature.clone())
            .with("visibility", "public")
            .with("is_async", false)
            .with("is_static", false)
            .with("is_abstract", false)
            .with("is_test", false)
            .with("line_start", p.line_start as i64)
            .with("line_end", p.line_end as i64);
        if p.namespace != "::" {
            props = props.with("parent_class", p.namespace.trim_start_matches("::").to_owned());
        }
        if !p.params.is_empty() {
            props = props.with("parameters", p.params.clone());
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
        let props = with_embedding_text(props, &ir.source, p.line_start, p.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        let owner = match (p.defined_in, p.block) {
            (Some(d), _) => proc_ids[d],
            (None, Some(b)) => namespace_ids[b],
            (None, None) => file_id,
        };
        graph.add_edge(owner, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        proc_ids.push(id);
        info.functions.push(id);
    }

    let mut modules: HashMap<String, NodeId> = HashMap::new();
    let design_reads: Vec<&String> = extra.eda.design_reads.iter().map(|(_, p)| p).filter(|p| !p.is_empty()).collect();
    for (name, kind) in model
        .sources
        .iter()
        .map(|s| (s, "source"))
        .chain(model.requires.iter().map(|r| (r, "package")))
        .chain(design_reads.into_iter().map(|d| (d, "design")))
    {
        let id = match modules.get(name) {
            Some(id) => *id,
            None => {
                let id = graph
                    .add_node(NodeType::Module, PropertyMap::new().with("name", name.clone()).with("is_external", "true").with("tcl_import", kind))
                    .map_err(graph_error)?;
                modules.insert(name.clone(), id);
                id
            }
        };
        graph.add_edge(file_id, id, EdgeType::Imports, PropertyMap::new()).map_err(graph_error)?;
        info.imports.push(id);
    }

    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<Value>)> = HashMap::new();
    let mut order: Vec<NodeId> = Vec::new();
    let mut values: HashMap<NodeId, Vec<Value>> = HashMap::new();
    for site in &model.sites {
        let caller = site.caller.map(|c| proc_ids[c]).unwrap_or(file_id);
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start_byte), "callee": site.name, "rawCallee": site.name,
                              "namespace": site.namespace, "args": site.args, "line": site.line, "column": site.col,
                              "startByte": site.start_byte, "endByte": site.end_byte, "reason": "tcl_scope", "isDirect": true,
                              "resolutionStatus": "unresolved"});
        if site.substitution {
            value["substitution"] = json!(true);
        }
        if site.builtin {
            value["builtin"] = json!(true);
        }
        if let Some(method) = &site.method {
            value["method"] = json!(method);
        }
        // a site of a braced argument, code only if the callee runs it
        if let Some((outer, arg)) = site.deferred {
            let o = &model.sites[outer];
            value["reason"] = json!("tcl_deferred");
            value["deferredOf"] = json!(format!("{path}:{}:{}", o.line, o.start_byte));
            value["deferredArg"] = json!(arg);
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
        if !entry.0.contains(&site.name) {
            entry.0.push(site.name.clone());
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

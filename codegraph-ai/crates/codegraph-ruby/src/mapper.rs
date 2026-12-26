// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper around the Ruby model: classes as Class
//   nodes, modules as Interface nodes, methods as Function nodes, and unresolved call sites on callers.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Ruby model to CodeGraph nodes and edges.
//!
//! classes are Class nodes and modules Interface nodes (one per
//! declaration, reopenings included); methods are Function nodes of their declaration.
//! The declarations, methods and constants of the file are kept on the CodeFile for
//! `ruby_bindings`; every site is an unresolved call site of its caller (the method around
//! it, else the file).

use crate::extractor::RubyIR;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{with_embedding_text, CommentSyntax, FileInfo, ParserError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["#"], block: &[("=begin", "=end")] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &RubyIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                .with("path", path.clone())
                .with("language", "ruby")
                .with("line_count", ir.module.line_count as i64)
                .with("rb_model", {
                    let mut m = json!({"decls": model.decls, "methods": model.methods, "constants": model.constants});
                    // (only when present: other files keep their model)
                    if !model.mixins.is_empty() {
                        m["mixins"] = json!(model.mixins);
                    }
                    // (only when present)
                    if !model.dynamic_mixins.is_empty() {
                        m["dynamic_mixins"] = json!(model.dynamic_mixins);
                    }
                    if !model.mixing_methods.is_empty() {
                        m["mixing_methods"] = json!(model.mixing_methods);
                    }
                    if !model.const_args.is_empty() {
                        m["const_args"] = json!(model.const_args);
                    }
                    m.to_string()
                }),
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

    // lexical full names as written (the resolver resolves compact paths)
    let mut names: Vec<String> = Vec::with_capacity(model.decls.len());
    let mut decl_ids = Vec::with_capacity(model.decls.len());
    for (index, d) in model.decls.iter().enumerate() {
        let path_text = d.path.trim_start_matches("::");
        let full = match d.outer {
            Some(o) if !d.path.starts_with("::") => format!("{}::{path_text}", names[o]),
            _ => path_text.to_owned(),
        };
        names.push(full.clone());
        let props = PropertyMap::new()
            .with("name", path_text.rsplit("::").next().unwrap_or("").to_owned())
            .with("qualified_name", full)
            .with("path", path.clone())
            .with("language", "ruby")
            .with("rb_decl", index as i64)
            .with("rb_kind", d.kind)
            .with("visibility", "public")
            .with("is_abstract", false)
            .with("line_start", d.line_start as i64)
            .with("line_end", d.line_end as i64);
        let props = with_embedding_text(props, &ir.source, d.line_start, d.line_end, &COMMENTS);
        let node_type = if d.kind == "module" { NodeType::Interface } else { NodeType::Class };
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        let owner = d.outer.map(|o| decl_ids[o]).unwrap_or(file_id);
        graph.add_edge(owner, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        if d.kind == "module" {
            info.traits.push(id);
        } else {
            info.classes.push(id);
        }
        decl_ids.push(id);
    }

    let mut method_ids = Vec::with_capacity(model.methods.len());
    for (index, m) in model.methods.iter().enumerate() {
        let owner = m.decl.map(|d| names[d].clone());
        let qualified = match &owner {
            Some(o) => format!("{o}{}{}", if m.singleton { "." } else { "#" }, m.name),
            None => m.name.clone(),
        };
        let mut props = PropertyMap::new()
            .with("name", m.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", "ruby")
            .with("rb_method", index as i64)
            .with("signature", m.signature.clone())
            .with("visibility", "public")
            .with("is_static", m.singleton)
            .with("is_async", false)
            .with("is_abstract", false)
            .with("line_start", m.line_start as i64)
            .with("line_end", m.line_end as i64);
        if let Some(o) = &owner {
            props = props.with("parent_class", o.clone());
        }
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
        let props = with_embedding_text(props, &ir.source, m.line_start, m.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        let owner_id = m.decl.map(|d| decl_ids[d]).unwrap_or(file_id);
        graph.add_edge(owner_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        method_ids.push(id);
        info.functions.push(id);
    }

    // the accessors of a class body are searchable nodes of their declaration, never call targets
    // (no `rb_method`; the declaration keeps the names as defined at run time)
    for a in &model.accessors {
        let qualified = format!("{}{}{}", names[a.decl], if a.singleton { "." } else { "#" }, a.name);
        let props = PropertyMap::new()
            .with("name", a.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", "ruby")
            .with("rb_accessor", a.kind.clone())
            .with("rb_dynamic", true)
            .with("references_tracked", false)
            .with("signature", a.signature.clone())
            .with("visibility", "public")
            .with("is_static", a.singleton)
            .with("parent_class", names[a.decl].clone())
            .with("line_start", a.line_start as i64)
            .with("line_end", a.line_end as i64);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        graph.add_edge(decl_ids[a.decl], id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    let mut modules: HashMap<String, NodeId> = HashMap::new();
    for (name, relative) in &model.requires {
        let id = match modules.get(name) {
            Some(id) => *id,
            None => {
                let id = graph
                    .add_node(NodeType::Module, PropertyMap::new().with("name", name.clone()).with("is_external", if *relative { "false" } else { "true" }))
                    .map_err(graph_error)?;
                modules.insert(name.clone(), id);
                id
            }
        };
        let mut edge = PropertyMap::new();
        if *relative {
            edge = edge.with("alias", "require_relative");
        }
        graph.add_edge(file_id, id, EdgeType::Imports, edge).map_err(graph_error)?;
        info.imports.push(id);
    }

    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<Value>)> = HashMap::new();
    let mut order: Vec<NodeId> = Vec::new();
    for site in &model.sites {
        let caller = site.caller.map(|c| method_ids[c]).unwrap_or(file_id);
        let callee = match (&site.constant, site.receiver) {
            (Some(c), _) => format!("{c}.{}", site.name),
            (None, "self") => format!("self.{}", site.name),
            (None, "other") => format!(".{}", site.name),
            _ => site.name.clone(),
        };
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start_byte), "callee": callee, "rawCallee": site.name,
                              "kind": "call", "line": site.line, "column": site.col, "startByte": site.start_byte, "endByte": site.end_byte,
                              "reason": "ruby_scope", "isDirect": true, "resolutionStatus": "unresolved",
                              "receiver": site.receiver, "context": site.context});
        if let Some(c) = &site.constant {
            value["constant"] = json!(c);
        }
        if let Some(n) = site.nesting {
            value["nesting"] = json!(n);
        }
        if site.vcall {
            value["vcall"] = json!(true);
        }
        if site.in_block {
            value["inBlock"] = json!(true);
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
    Ok(info)
}

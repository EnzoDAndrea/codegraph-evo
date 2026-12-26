// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper to build the graph from the Kotlin model:
//   Class/Interface/Function nodes, a file-level model table, qualified names and unresolved call sites.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Kotlin model to CodeGraph nodes and edges.
//!
//! the file node carries the model tables (`kotlin_model`: package,
//! imports, declarations); classes, objects and companions are Class nodes (interfaces
//! Interface nodes), functions and secondary constructors
//! Function nodes; every declaration node has its index `kotlin_decl`. Sites are explicit
//! unresolved call sites of the innermost declaration node, resolved across files by the
//! server's `kotlin_bindings`, which reads the model and `kotlin_decl`, never the names.
//! `name` is the simple name and `qualified_name` the dotted container path
//! (`ai.pkg.GraphPanel`, `ai.pkg.GraphPanel.load`); the class FQN is also `kotlin_fqn`.

use crate::extractor::KotlinIR;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

const CLASS_KINDS: &[&str] = &["class", "interface", "object", "companion", "enum"];

pub(crate) fn ir_to_graph(ir: &KotlinIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let mut tables = model.clone();
    tables.sites.clear();
    let mut file_props = PropertyMap::new()
        .with("name", ir.module.name.clone())
        .with("path", path.clone())
        .with("language", "kotlin")
        .with("line_count", ir.module.line_count as i64)
        .with("kotlin_model", serde_json::to_string(&tables).unwrap());
    // syntax errors: the declarations of the error-free subtrees only
    if ir.partial {
        file_props = file_props.with("parse_status", "partial");
    }
    let file_id = graph.add_node(NodeType::CodeFile, file_props).map_err(graph_error)?;

    let package = model.package.join(".");
    let mut qualified: Vec<Option<String>> = Vec::with_capacity(model.decls.len());
    let mut nodes: Vec<Option<NodeId>> = Vec::with_capacity(model.decls.len());
    // dotted path of every declaration (classes: their FQN; members and locals: container + name)
    let mut dotted: Vec<String> = Vec::with_capacity(model.decls.len());
    let (mut functions, mut classes, mut traits) = (Vec::new(), Vec::new(), Vec::new());
    for (i, d) in model.decls.iter().enumerate() {
        let parent_q = d.parent.and_then(|p| qualified[p].clone());
        let is_class = CLASS_KINDS.contains(&d.kind.as_str());
        let q = if is_class && !d.local && d.parent.is_none_or(|p| qualified[p].is_some()) {
            Some(match &parent_q {
                Some(pq) => format!("{pq}.{}", d.name),
                None if package.is_empty() => d.name.clone(),
                None => format!("{package}.{}", d.name),
            })
        } else {
            None
        };
        qualified.push(q.clone());
        let path_name = q.clone().unwrap_or_else(|| match d.parent {
            Some(p) => format!("{}.{}", dotted[p], d.name),
            None if package.is_empty() => d.name.clone(),
            None => format!("{package}.{}", d.name),
        });
        dotted.push(path_name.clone());
        let node_type = match d.kind.as_str() {
            "interface" => NodeType::Interface,
            k if CLASS_KINDS.contains(&k) => NodeType::Class,
            // `init` blocks and accessors with a body are the callers of their calls
            "function" | "constructor" | "init" | "getter" | "setter" => NodeType::Function,
            _ => {
                nodes.push(None);
                continue;
            }
        };
        // the declaration around an accessor is the one around its property
        let around = if matches!(d.kind.as_str(), "getter" | "setter") { d.parent.and_then(|p| model.decls[p].parent) } else { d.parent };
        let owner = around.and_then(|p| qualified[p].clone()).or_else(|| around.map(|p| model.decls[p].name.clone()));
        let mut props = PropertyMap::new()
            .with("name", d.name.clone())
            .with("qualified_name", path_name)
            .with("path", path.clone())
            .with("language", "kotlin")
            .with("kotlin_kind", d.kind.clone())
            .with("kotlin_decl", i as i64)
            .with("line_start", d.line as i64)
            .with("line_end", ir.line_ends[i] as i64);
        if d.local {
            props = props.with("kotlin_local", true);
        }
        if d.object_member {
            // a closure for the queries (callers, callees, open sites, impact)
            props = props.with("kotlin_object_member", true);
        }
        if let Some(fqn) = q.as_ref().filter(|_| is_class) {
            props = props.with("kotlin_fqn", fqn.clone());
        }
        if let Some(r) = &d.receiver {
            props = props.with("kotlin_receiver", r.clone());
        }
        let member = owner.is_some();
        if let Some(o) = owner {
            props = props.with("parent_class", o);
        }
        match &ir.props[i] {
            Some(p) => {
                props = props.with("visibility", p.visibility.clone()).with("signature", p.signature.clone());
                if let Some(doc) = &p.doc {
                    props = props.with("doc", doc.clone());
                }
                if !p.modifiers.is_empty() {
                    props = props.with("attributes", p.modifiers.clone());
                }
                if !p.annotation_uses.is_empty() {
                    let list: Vec<serde_json::Value> = p
                        .annotation_uses
                        .iter()
                        .map(|(element, annotation)| {
                            let element = if element == "function" && member { "method" } else { element.as_str() };
                            serde_json::json!({"element": element, "annotation": annotation})
                        })
                        .collect();
                    props = props.with("annotation_uses", serde_json::Value::Array(list).to_string());
                }
                if let Some(rt) = &p.return_type {
                    props = props.with("return_type", rt.clone());
                }
                if node_type == NodeType::Function {
                    props = props.with("parameters", p.parameters.clone()).with("is_test", p.is_test);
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
            }
            None => props = props.with("visibility", "public").with("signature", d.name.clone()),
        }
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        let container = around.and_then(|p| nodes[p]).unwrap_or(file_id);
        graph.add_edge(container, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        nodes.push(Some(id));
        match node_type {
            NodeType::Function => functions.push(id),
            NodeType::Interface => traits.push(id),
            _ => classes.push(id),
        }
    }

    // Imports: one external Module node per imported path.
    let mut imports = Vec::new();
    let mut modules: HashMap<String, NodeId> = HashMap::new();
    for imp in &model.imports {
        let name = imp.path.join(".");
        let id = match modules.get(&name) {
            Some(id) => *id,
            None => {
                let id = graph
                    .add_node(NodeType::Module, PropertyMap::new().with("name", name.clone()).with("is_external", "true"))
                    .map_err(graph_error)?;
                modules.insert(name, id);
                id
            }
        };
        imports.push(id);
        let mut props = PropertyMap::new();
        if let Some(alias) = &imp.alias {
            props = props.with("alias", alias.clone());
        }
        if imp.star {
            props = props.with("is_wildcard", "true");
        }
        graph.add_edge(file_id, id, EdgeType::Imports, props).map_err(graph_error)?;
    }

    // Sites belong to the innermost declaration with a node (properties have none).
    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    let mut order = Vec::new();
    for site in &model.sites {
        let mut c = site.caller;
        while let Some(i) = c {
            if nodes[i].is_some() {
                break;
            }
            c = model.decls[i].parent;
        }
        let caller = c.and_then(|i| nodes[i]).unwrap_or(file_id);
        let value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start), "callee": site.name, "kind": site.kind,
                          "kotlin_site": site, "line": site.line, "startByte": site.start, "endByte": site.end,
                          "reason": "kotlin_scope", "isDirect": true, "resolutionStatus": "unresolved"});
        let entry = unresolved.entry(caller).or_insert_with(|| {
            order.push(caller);
            Default::default()
        });
        if !entry.0.contains(&site.name) {
            entry.0.push(site.name.clone());
        }
        entry.1.push(value);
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

    // `typealias` declarations as Type nodes, searchable by name. They are added after the in-file call-site
    // attribution, never carry `kotlin_decl` (the only key `kotlin_bindings` maps to nodes) and the model tables keep
    // them as before, so no call or reference can target them.
    for (i, d) in model.decls.iter().enumerate() {
        if d.kind != "typealias" {
            continue;
        }
        let mut container = d.parent;
        while let Some(p) = container {
            if nodes[p].is_some() {
                break;
            }
            container = model.decls[p].parent;
        }
        let container = container.and_then(|p| nodes[p]).unwrap_or(file_id);
        let mut props = PropertyMap::new()
            .with("name", d.name.clone())
            .with("qualified_name", dotted[i].clone())
            .with("path", path.clone())
            .with("language", "kotlin")
            .with("kotlin_kind", "typealias")
            .with("line_start", d.line as i64)
            .with("line_end", ir.line_ends[i] as i64)
            .with("references_tracked", false);
        match &ir.props[i] {
            Some(p) => {
                props = props.with("visibility", p.visibility.clone()).with("signature", p.signature.clone());
                if let Some(doc) = &p.doc {
                    props = props.with("doc", doc.clone());
                }
            }
            None => props = props.with("visibility", "public"),
        }
        if d.local {
            props = props.with("kotlin_local", true);
        }
        let id = graph.add_node(NodeType::Type, props).map_err(graph_error)?;
        graph.add_edge(container, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    Ok(FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions,
        classes,
        traits,
        imports,
        parse_time: Duration::ZERO,
        line_count: ir.module.line_count,
        byte_count: 0,
    })
}

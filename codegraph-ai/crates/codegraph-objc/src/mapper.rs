// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper from the Objective-C facts: Class,
//   Interface and Function nodes, import edges and unresolved call sites.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Objective-C facts to CodeGraph nodes and edges.
//!
//! the file node carries the facts (`objc_model`, sites go to their
//! callers); containers are Class nodes (protocols Interface nodes) with `objc_container`,
//! methods and C functions are Function nodes with `objc_method`/`objc_function`, every
//! `#import` is an Imports edge to an external Module node. Sites are explicit unresolved
//! call sites of the enclosing method or function (or the file), resolved across files by
//! the server's `objc_bindings`.

use crate::extractor::ObjcIR;
use crate::model::{Caller, Desc};
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

fn describe(mut props: PropertyMap, d: &Desc) -> PropertyMap {
    props = props.with("signature", d.signature.clone()).with("line_end", d.line_end as i64).with("parameters", d.parameters.clone());
    if let Some(doc) = &d.doc {
        props = props.with("doc", doc.clone());
    }
    if let Some(c) = &d.complexity {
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
    if let Some(b) = &d.body_prefix {
        props = props.with("body_prefix", b.clone());
    }
    props
}

pub(crate) fn ir_to_graph(ir: &ObjcIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let a = &ir.analysis;
    let model = &a.model;
    let mut facts = model.clone();
    facts.sites.clear();
    let mut file_props = PropertyMap::new()
        .with("name", ir.module.name.clone())
        .with("path", path.clone())
        .with("language", "objc")
        .with("line_count", ir.module.line_count as i64)
        .with("objc_model", serde_json::to_string(&facts).unwrap());
    if a.syntax_error {
        file_props = file_props.with("objc_syntax_error", true);
    }
    let file_id = graph.add_node(NodeType::CodeFile, file_props).map_err(graph_error)?;

    let mut classes = Vec::new();
    let mut traits = Vec::new();
    let mut container_ids = Vec::with_capacity(model.containers.len());
    for (i, c) in model.containers.iter().enumerate() {
        let display = match (c.kind.as_str(), &c.category) {
            ("extension", _) => format!("{}()", c.name),
            (_, Some(cat)) => format!("{}({cat})", c.name),
            _ => c.name.clone(),
        };
        let line_end = c.end_line;
        let mut props = PropertyMap::new()
            .with("name", display.clone())
            // the container as the language names it (`Box`, `Box(Cat)`, `Box()`), never path or line; the
            // interface and the implementation of a class stay distinct by `objc_kind` and `objc_container`
            .with("qualified_name", display.clone())
            .with("path", path.clone())
            .with("language", "objc")
            .with("objc_container", i as i64)
            .with("objc_kind", c.kind.clone())
            .with("visibility", "public")
            .with("line_start", c.line as i64)
            .with("line_end", line_end as i64);
        if let Some(s) = &c.superclass {
            props = props.with("superclass", s.clone());
        }
        let protocol = c.kind == "protocol";
        let id = graph.add_node(if protocol { NodeType::Interface } else { NodeType::Class }, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        if protocol {
            traits.push(id);
        } else {
            classes.push(id);
        }
        container_ids.push(id);
    }

    let mut functions = Vec::new();
    let mut method_ids: HashMap<usize, NodeId> = HashMap::new();
    for (i, (m, d)) in model.methods.iter().zip(&a.method_desc).enumerate() {
        let c = &model.containers[m.container];
        let owner = match (c.kind.as_str(), &c.category) {
            ("extension", _) => format!("{}()", c.name),
            (_, Some(cat)) => format!("{}({cat})", c.name),
            _ => c.name.clone(),
        };
        let props = PropertyMap::new()
            .with("name", m.selector.clone())
            .with("qualified_name", format!("{}[{owner} {}]", m.kind, m.selector))
            .with("path", path.clone())
            .with("language", "objc")
            .with("objc_method", i as i64)
            .with("objc_selector", m.selector.clone())
            .with("objc_kind", m.kind.clone())
            .with("objc_definition", m.definition)
            .with("parent_class", c.name.clone())
            .with("visibility", "public")
            .with("is_static", m.kind == "+")
            .with("line_start", m.line as i64);
        let id = graph.add_node(NodeType::Function, describe(props, d)).map_err(graph_error)?;
        graph.add_edge(container_ids[m.container], id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        if m.definition {
            method_ids.insert(m.start, id);
        }
        functions.push(id);
    }
    let mut function_ids: HashMap<usize, NodeId> = HashMap::new();
    for (i, (f, d)) in model.functions.iter().zip(&a.function_desc).enumerate() {
        let props = PropertyMap::new()
            .with("name", f.name.clone())
            // a C function is named by its identifier (never path or line)
            .with("qualified_name", f.name.clone())
            .with("path", path.clone())
            .with("language", "objc")
            .with("objc_function", i as i64)
            .with("visibility", if f.is_static { "private" } else { "public" })
            .with("is_static", f.is_static)
            .with("line_start", f.line as i64);
        let id = graph.add_node(NodeType::Function, describe(props, d)).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        function_ids.insert(f.start, id);
        functions.push(id);
    }

    let mut imports = Vec::new();
    let mut modules: HashMap<String, NodeId> = HashMap::new();
    for imp in &model.imports {
        let id = match modules.get(imp) {
            Some(id) => *id,
            None => {
                let id = graph
                    .add_node(NodeType::Module, PropertyMap::new().with("name", imp.clone()).with("is_external", "true"))
                    .map_err(graph_error)?;
                modules.insert(imp.clone(), id);
                id
            }
        };
        imports.push(id);
        graph.add_edge(file_id, id, EdgeType::Imports, PropertyMap::new()).map_err(graph_error)?;
    }

    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    let mut order = Vec::new();
    let mut values: HashMap<NodeId, Vec<serde_json::Value>> = HashMap::new();
    for site in &model.sites {
        let caller = match &site.caller {
            Some(Caller::Method { at }) => method_ids.get(at).copied(),
            Some(Caller::Function { at }) => function_ids.get(at).copied(),
            None => None,
        }
        .unwrap_or(file_id);
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start), "callee": site.name, "kind": site.kind,
                          "objc_site": site, "line": site.line, "column": site.col, "startByte": site.start, "endByte": site.end,
                          "reason": "objc_scope", "isDirect": true, "resolutionStatus": "unresolved"});
        if site.kind == "value" {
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
        let (names, sites) = unresolved.remove(&caller).unwrap();
        let node = graph.get_node(caller).map_err(graph_error)?;
        let props = node
            .properties
            .clone()
            .with("unresolved_call_sites", serde_json::to_string(&sites).unwrap())
            .with("unresolved_calls", names);
        graph.update_node_properties(caller, props).map_err(graph_error)?;
    }

    // `typedef` names as Type nodes, searchable by name. They are added after the call sites, carry no
    // `objc_container`/`objc_method`/`objc_function` key and are not in `objc_model` (whose `typedefs` are unchanged),
    // so no call or reference can target them.
    for alias in &a.type_aliases {
        let props = PropertyMap::new()
            .with("name", alias.name.clone())
            .with("qualified_name", alias.name.clone())
            .with("path", path.clone())
            .with("language", "objc")
            .with("objc_kind", "typedef")
            .with("visibility", "public")
            .with("line_start", alias.line as i64)
            .with("line_end", alias.end_line as i64)
            .with("references_tracked", false);
        let id = graph.add_node(NodeType::Type, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    // (schema): C prototypes as signature Function nodes of the file, searchable by name. Added after
    // the call sites, without `objc_function` and outside `objc_model`; `is_signature` keeps them out of the server's
    // name maps, so no call or import can target them.
    for p in &a.prototypes {
        let mut props = PropertyMap::new()
            .with("name", p.name.clone())
            .with("qualified_name", p.name.clone())
            .with("path", path.clone())
            .with("language", "objc")
            .with("objc_kind", "prototype")
            .with("signature", p.signature.clone())
            .with("visibility", if p.is_static { "private" } else { "public" })
            .with("is_static", p.is_static)
            .with("is_signature", true)
            .with("line_start", p.line as i64)
            .with("line_end", p.end_line as i64)
            .with("references_tracked", false);
        if p.is_extern {
            props = props.with("is_extern", true);
        }
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    // every attribute of the text (methods, properties, instance variables,
    // parameters, containers, C declarations) on the node it belongs to
    codegraph_parser_api::cfamily_attributes::annotate(graph, file_id, &ir.source, &crate::ts_objc::language());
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

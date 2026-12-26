// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps contracts, libraries, interfaces, functions and modifiers
//   from the new model, records call sites as unresolved and represents remappings.txt as a file node.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Solidity model to CodeGraph nodes and edges.
//!
//! contracts and libraries are Class nodes and interfaces Interface
//! nodes; functions, modifiers and constructors are Function nodes of their contract (free
//! functions of the file). The imports, contracts and functions of the file are kept on the
//! CodeFile for `solidity_bindings`; every site is an unresolved call site of its caller (the
//! function around it, else the file). `remappings.txt` is a CodeFile with its remappings.

use crate::extractor::{Content, SolidityIR};
use crate::model::Model;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{with_embedding_text, CommentSyntax, FileInfo, ParserError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["//", "///"], block: &[("/*", "*/")] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &SolidityIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let mut props = PropertyMap::new()
        .with("name", ir.module.name.clone())
        .with("path", path.clone())
        .with("language", "solidity")
        .with("line_count", ir.module.line_count as i64);
    props = match &ir.content {
        Content::Source(m) => props.with(
            "solidity_model",
            json!({"imports": m.imports, "contracts": m.contracts, "functions": m.functions, "otherNames": m.other_names, "usings": m.usings, "structs": m.structs}).to_string(),
        ),
        Content::Remappings(r) => props.with("solidity_remappings", json!(r).to_string()),
    };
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
    let Content::Source(model) = &ir.content else { return Ok(info) };
    map_model(ir, model, graph, file_id, &path, &mut info)?;
    Ok(info)
}

fn map_model(ir: &SolidityIR, model: &Model, graph: &mut CodeGraph, file_id: NodeId, path: &str, info: &mut FileInfo) -> Result<(), ParserError> {
    let mut contract_ids = Vec::with_capacity(model.contracts.len());
    for (index, c) in model.contracts.iter().enumerate() {
        let props = PropertyMap::new()
            .with("name", c.name.clone())
            .with("qualified_name", c.name.clone())
            .with("path", path.to_owned())
            .with("language", "solidity")
            .with("solidity_contract", index as i64)
            .with("solidity_kind", c.kind)
            .with("visibility", "public")
            .with("is_abstract", c.is_abstract || c.kind == "interface")
            .with("line_start", c.line_start as i64)
            .with("line_end", c.line_end as i64);
        let props = with_embedding_text(props, &ir.source, c.line_start, c.line_end, &COMMENTS);
        let interface = c.kind == "interface";
        let id = graph.add_node(if interface { NodeType::Interface } else { NodeType::Class }, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        if interface {
            info.traits.push(id);
        } else {
            info.classes.push(id);
        }
        contract_ids.push(id);
    }

    let mut function_ids = Vec::with_capacity(model.functions.len());
    for (index, f) in model.functions.iter().enumerate() {
        let owner = f.contract.map(|c| &model.contracts[c]);
        let qualified = match owner {
            Some(c) => format!("{}.{}", c.name, f.name),
            None => f.name.clone(),
        };
        let mut props = PropertyMap::new()
            .with("name", f.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.to_owned())
            .with("language", "solidity")
            .with("solidity_function", index as i64)
            .with("solidity_kind", f.kind)
            .with("signature", f.signature.clone())
            .with("visibility", f.visibility)
            .with("is_static", owner.is_some_and(|c| c.kind == "library"))
            .with("is_async", false)
            .with("is_abstract", !f.has_body)
            .with("line_start", f.line_start as i64)
            .with("line_end", f.line_end as i64);
        if let Some(c) = owner {
            props = props.with("parent_class", c.name.clone()).with("is_method", "true");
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
        let props = with_embedding_text(props, &ir.source, f.line_start, f.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        let owner_id = f.contract.map(|c| contract_ids[c]).unwrap_or(file_id);
        graph.add_edge(owner_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        function_ids.push(id);
        info.functions.push(id);
    }

    // structs, enums, events, errors and user-defined value types as Type nodes of their contract (or
    // file), searchable by name; outside every resolution index (never a call target).
    for t in &model.types {
        let owner = t.contract.map(|c| &model.contracts[c]);
        let qualified = match owner {
            Some(c) => format!("{}.{}", c.name, t.name),
            None => t.name.clone(),
        };
        let mut props = PropertyMap::new()
            .with("name", t.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.to_owned())
            .with("language", "solidity")
            .with("solidity_kind", t.kind)
            .with("visibility", "public")
            .with("references_tracked", false)
            .with("line_start", t.line_start as i64)
            .with("line_end", t.line_end as i64);
        if let Some(c) = owner {
            props = props.with("parent_class", c.name.clone());
        }
        let props = with_embedding_text(props, &ir.source, t.line_start, t.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Type, props).map_err(graph_error)?;
        let owner_id = t.contract.map(|c| contract_ids[c]).unwrap_or(file_id);
        graph.add_edge(owner_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    let mut modules: HashMap<String, NodeId> = HashMap::new();
    for import in &model.imports {
        let id = match modules.get(&import.path) {
            Some(id) => *id,
            None => {
                let id = graph
                    .add_node(NodeType::Module, PropertyMap::new().with("name", import.path.clone()).with("is_external", "true"))
                    .map_err(graph_error)?;
                modules.insert(import.path.clone(), id);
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
        let caller = site.caller.map(|c| function_ids[c]).unwrap_or(file_id);
        let callee = match &site.qualifier {
            Some(q) => format!("{q}.{}", site.name),
            None => site.name.clone(),
        };
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start_byte), "callee": callee, "rawCallee": site.name,
                              "kind": site.kind, "args": site.args, "line": site.line, "column": site.col, "startByte": site.start_byte,
                              "endByte": site.end_byte, "reason": "solidity_scope", "isDirect": true, "resolutionStatus": "unresolved"});
        if let Some(q) = &site.qualifier {
            value["qualifier"] = json!(q);
        }
        if let Some(c) = site.contract {
            value["contract"] = json!(c);
        }
        if site.local {
            value["local"] = json!(true);
        }
        if let Some(t) = &site.receiver_type {
            value["receiverType"] = json!(t);
        }
        if site.arg_types.iter().any(|t| !t.is_empty()) {
            value["argTypes"] = json!(site.arg_types);
        }
        if let Some(chain) = &site.receiver_chain {
            value["receiverChain"] = json!(chain);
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
        let (names, sites) = &unresolved[&caller];
        let node = graph.get_node(caller).map_err(graph_error)?;
        let props = node
            .properties
            .clone()
            .with("unresolved_call_sites", serde_json::to_string(sites).unwrap())
            .with("unresolved_calls", names.clone());
        graph.update_node_properties(caller, props).map_err(graph_error)?;
    }
    Ok(())
}

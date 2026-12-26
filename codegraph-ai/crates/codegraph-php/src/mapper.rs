// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper to build graph nodes from the PHP model:
//   classes, traits and enums as Class nodes, interfaces, functions, methods, and unresolved call sites; drops the
//   controller heuristics and old tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the PHP model to CodeGraph nodes and edges.
//!
//! classes, traits and enums are Class nodes, interfaces Interface
//! nodes; functions and methods Function nodes. Every site is an unresolved call site of its
//! caller (the innermost function or method, else the file), resolved by `php_bindings`
//! across the repository.

use crate::extractor::PhpIR;
use crate::model::ClassScope;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{with_embedding_text, CommentSyntax, FileInfo, ParserError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["//", "#"], block: &[("/*", "*/")] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &PhpIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                .with("path", path.clone())
                .with("language", "php")
                .with("line_count", ir.module.line_count as i64),
        )
        .map_err(graph_error)?;

    let mut class_ids = Vec::with_capacity(model.classes.len());
    let (mut classes, mut traits) = (Vec::new(), Vec::new());
    for class in &model.classes {
        let short = class.name.rsplit('\\').next().unwrap_or("").to_owned();
        let mut props = PropertyMap::new()
            .with("name", short)
            .with("qualified_name", class.name.clone())
            .with("path", path.clone())
            .with("language", "php")
            .with("php_kind", class.kind)
            .with("php_traits", class.traits.clone())
            .with("php_interfaces", class.interfaces.clone())
            .with("php_trait_rules", class.trait_rules)
            .with("php_conditional", class.conditional)
            .with("is_final", class.is_final)
            .with("is_abstract", class.is_abstract)
            .with("visibility", "public")
            .with("line_start", class.line_start as i64)
            .with("line_end", class.line_end as i64);
        if let Some(parent) = &class.parent {
            props = props.with("php_parent", parent.clone());
        }
        if !class.properties.is_empty() {
            let types: serde_json::Map<String, Value> = class.properties.iter().map(|(n, t)| (n.clone(), json!(t))).collect();
            props = props.with("php_property_types", Value::Object(types).to_string());
            if !class.private_properties.is_empty() {
                props = props.with("php_private_properties", class.private_properties.clone());
            }
        }
        if !class.annotations.is_empty() {
            let list: Vec<Value> = class.annotations.iter().map(|(element, annotation, qualified)| json!({"element": element, "annotation": annotation, "qualified": qualified})).collect();
            props = props.with("annotation_uses", Value::Array(list).to_string());
        }
        let props = with_embedding_text(props, &ir.source, class.line_start, class.line_end, &COMMENTS);
        let node_type = if class.kind == "interface" { NodeType::Interface } else { NodeType::Class };
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        if class.kind == "interface" || class.kind == "trait" {
            traits.push(id);
        } else {
            classes.push(id);
        }
        class_ids.push(id);
    }

    let mut function_ids = Vec::with_capacity(model.functions.len());
    let mut functions = Vec::new();
    for function in &model.functions {
        let (short, qualified, parent) = match function.class {
            Some(c) => (function.name.clone(), format!("{}::{}", model.classes[c].name, function.name), Some(c)),
            None => (function.name.rsplit('\\').next().unwrap_or("").to_owned(), function.name.clone(), None),
        };
        let mut props = PropertyMap::new()
            .with("name", short)
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", "php")
            .with("signature", function.signature.clone())
            .with("visibility", function.visibility)
            .with("is_static", function.is_static)
            .with("is_final", function.is_final)
            .with("is_abstract", function.is_abstract)
            .with("php_conditional", function.conditional)
            .with("line_start", function.line_start as i64)
            .with("line_end", function.line_end as i64);
        if let Some(c) = parent {
            props = props.with("parent_class", model.classes[c].name.clone()).with("is_method", "true");
        }
        if let Some(t) = &function.return_type {
            props = props.with("php_return_type", t.clone());
        }
        if let Some(c) = &function.complexity {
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
        if !function.annotations.is_empty() {
            let list: Vec<Value> = function.annotations.iter().map(|(element, annotation, qualified)| json!({"element": element, "annotation": annotation, "qualified": qualified})).collect();
            props = props.with("annotation_uses", Value::Array(list).to_string());
        }
        let props = with_embedding_text(props, &ir.source, function.line_start, function.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        let owner = parent.map(|c| class_ids[c]).unwrap_or(file_id);
        graph.add_edge(owner, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        function_ids.push(id);
        functions.push(id);
    }

    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<Value>)> = HashMap::new();
    let mut order: Vec<NodeId> = Vec::new();
    let mut values: HashMap<NodeId, Vec<Value>> = HashMap::new();
    for site in &model.sites {
        let caller = site.caller.map(|c| function_ids[c]).unwrap_or(file_id);
        let callee = match (site.kind, &site.class) {
            ("new", Some(class)) => format!("new {class}"),
            ("static", Some(class)) => format!("{class}::{}", site.text),
            ("method", _) => format!("->{}", site.text),
            ("call", _) => site.candidates.first().cloned().unwrap_or_else(|| site.text.clone()),
            _ => site.text.clone(),
        };
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start_byte), "callee": callee, "rawCallee": site.text,
                              "kind": site.kind, "line": site.line, "column": site.col, "startByte": site.start_byte, "endByte": site.end_byte,
                              "reason": "php_scope", "isDirect": true, "resolutionStatus": "unresolved"});
        if !site.candidates.is_empty() {
            value["candidates"] = json!(site.candidates);
        }
        if let Some(class) = &site.class {
            value["class"] = json!(class);
        }
        if site.this {
            value["this"] = json!(true);
        }
        if site.in_closure {
            value["inClosure"] = json!(true);
        }
        if let Some(receiver) = &site.receiver {
            if !site.passed_to.is_empty() {
                value["passedTo"] = json!(site.passed_to);
            }
            value["receiver"] = receiver.clone();
        }
        match site.scope {
            ClassScope::Named(c) => value["scope"] = json!(model.classes[c].name),
            ClassScope::Anonymous => value["scope"] = json!("class@anonymous"),
            ClassScope::None => {}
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

    // `use` of a class, function or constant: an Imports edge to the module node of the
    // fully qualified name (what `find_by_imports` matches). The declaring symbol is not a target: an imported
    // class used only as a type or constant would then count as a dead import.
    let mut modules: HashMap<&str, NodeId> = HashMap::new();
    let mut imports = Vec::new();
    for import in &model.imports {
        let module = match modules.get(import.name.as_str()) {
            Some(id) => *id,
            None => {
                let props = PropertyMap::new()
                    .with("name", import.name.clone())
                    .with("owner_path", path.clone())
                    .with("language", "php")
                    .with("is_external", "true");
                let id = graph.add_node(NodeType::Module, props).map_err(graph_error)?;
                modules.insert(import.name.as_str(), id);
                imports.push(id);
                id
            }
        };
        let mut props = PropertyMap::new().with("import_line", import.line as i64).with("php_use_kind", import.kind);
        if let Some(alias) = &import.alias {
            props = props.with("php_alias", alias.clone());
        }
        graph.add_edge(file_id, module, EdgeType::Imports, props).map_err(graph_error)?;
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

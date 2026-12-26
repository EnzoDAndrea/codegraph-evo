// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps the Perl-specific IR to the graph with embedding text,
//   comment syntax and JSON properties, and replaces the old unit tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Perl model to CodeGraph nodes and edges.
//!
//! the packages of a file are Class nodes, subs Function nodes of their
//! package. Every sub site is an unresolved call site of its caller (the innermost named
//! sub, else the package), resolved by `perl_bindings` across the repository.

use crate::extractor::PerlIR;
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

pub(crate) fn ir_to_graph(ir: &PerlIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                .with("path", path.clone())
                .with("language", "perl")
                .with("line_count", ir.module.line_count as i64)
                .with("perl_model", json!({"packages": model.packages, "subs": model.subs}).to_string()),
        )
        .map_err(graph_error)?;
    if !model.rebound.is_empty() {
        // names whose sub a typeglob assignment of this file may replace
        let props = graph.get_node(file_id).map_err(graph_error)?.properties.clone().with("perl_rebound_subs", model.rebound.clone());
        graph.update_node_properties(file_id, props).map_err(graph_error)?;
    }

    let mut package_ids: HashMap<String, NodeId> = HashMap::new();
    let mut classes = Vec::new();
    for package in &model.packages {
        let props = PropertyMap::new()
            .with("name", package.name.clone())
            .with("qualified_name", package.name.clone())
            .with("path", path.clone())
            .with("language", "perl")
            .with("perl_kind", "package")
            .with("line_start", package.line_start as i64)
            .with("line_end", package.line_end as i64);
        // the parents written in the file (resolved by `perl_bindings`)
        let parents: Vec<String> = model.parents.iter().filter(|(p, _)| *p == package.name).map(|(_, parent)| parent.clone()).fold(Vec::new(), |mut acc, p| {
            if !acc.contains(&p) {
                acc.push(p);
            }
            acc
        });
        let props = if parents.is_empty() { props } else { props.with("perl_parents", parents) };
        let fields: Vec<_> = model.fields.iter().filter(|(p, _, _)| *p == package.name).map(|(_, key, value)| (key, value)).collect();
        let props = if fields.is_empty() { props } else { props.with("perl_fields", serde_json::to_string(&fields).unwrap_or_default()) };
        let id = graph.add_node(NodeType::Class, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        package_ids.insert(package.name.clone(), id);
        classes.push(id);
    }

    let mut sub_ids = Vec::with_capacity(model.subs.len());
    let mut functions = Vec::new();
    for (index, sub) in model.subs.iter().enumerate() {
        let props = PropertyMap::new()
            .with("name", sub.name.clone())
            .with("qualified_name", format!("{}::{}", sub.package, sub.name))
            .with("path", path.clone())
            .with("language", "perl")
            .with("perl_sub", index as i64)
            .with("signature", sub.signature.clone())
            .with("visibility", "public")
            .with("line_start", sub.line_start as i64)
            .with("line_end", sub.line_end as i64)
            .with("parent_class", sub.package.clone());
        let props = match sub.constructs {
            Some(kind) => props.with("perl_constructs", kind),
            None => props,
        };
        // sub attributes (text: handlers live in the packages' MODIFY_CODE_ATTRIBUTES)
        let props = if sub.attributes.is_empty() {
            props
        } else {
            let uses: Vec<serde_json::Value> = sub
                .attributes
                .iter()
                .map(|(name, value)| {
                    let mut u = json!({"element": "function", "annotation": format!(":{name}")});
                    if let Some(v) = value {
                        u["value"] = v.trim_start_matches('(').trim_end_matches(')').to_owned().into();
                    }
                    u
                })
                .collect();
            props.with("annotation_uses", serde_json::to_string(&uses).unwrap())
        };
        let props = with_embedding_text(props, &ir.source, sub.line_start, sub.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        let parent = package_ids.get(&sub.package).copied().unwrap_or(file_id);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        sub_ids.push(id);
        functions.push(id);
    }

    // accessors (Function) and constants (Variable) of their package: searchable, never call
    // targets (no `perl_sub`), the name is defined at run time
    for g in &model.generated {
        let props = PropertyMap::new()
            .with("name", g.name.clone())
            .with("qualified_name", format!("{}::{}", g.package, g.name))
            .with("path", path.clone())
            .with("language", "perl")
            .with("perl_kind", g.kind)
            .with("perl_dynamic", true)
            .with("references_tracked", false)
            .with("signature", g.signature.clone())
            .with("visibility", "public")
            .with("line_start", g.line_start as i64)
            .with("line_end", g.line_end as i64)
            .with("parent_class", g.package.clone());
        let node_type = if g.kind == "constant" { NodeType::Variable } else { NodeType::Function };
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        let parent = package_ids.get(&g.package).copied().unwrap_or(file_id);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    // one Imports edge per `use`/`require`, to an external module node of the file (the
    // binder moves it to the repository's package)
    let mut modules: HashMap<String, NodeId> = HashMap::new();
    let mut imports = Vec::new();
    for import in &model.imports {
        let id = match modules.get(&import.module) {
            Some(id) => *id,
            None => {
                let id = graph
                    .add_node(NodeType::Module, PropertyMap::new().with("name", import.module.clone()).with("is_external", "true").with("language", "perl"))
                    .map_err(graph_error)?;
                modules.insert(import.module.clone(), id);
                imports.push(id);
                id
            }
        };
        let props = PropertyMap::new()
            .with("import_line", import.line as i64)
            .with("perl_package", import.package.clone())
            .with("perl_import_kind", import.kind)
            .with("perl_imported", import.symbols.clone());
        graph.add_edge(file_id, id, EdgeType::Imports, props).map_err(graph_error)?;
    }

    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<Value>)> = HashMap::new();
    let mut order: Vec<NodeId> = Vec::new();
    for site in &model.sites {
        let caller = match site.caller {
            Some(c) => sub_ids[c],
            None => package_ids.get(&site.current).copied().unwrap_or(file_id),
        };
        let callee = match &site.package {
            Some(p) if site.kind != "method" => format!("{p}::{}", site.name),
            Some(p) if site.dynamic => format!("->{p}::{}", site.name),
            Some(p) => format!("{p}->{}", site.name),
            None if site.kind == "method" => format!("->{}", site.name),
            None => site.name.clone(),
        };
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start_byte), "callee": callee, "rawCallee": site.name,
                              "kind": site.kind, "line": site.line, "column": site.col, "startByte": site.start_byte, "endByte": site.end_byte,
                              "statementLine": site.statement_line, "statementEndLine": site.statement_end_line, "package": site.current, "reason": "perl_scope", "isDirect": true,
                              "resolutionStatus": "unresolved"});
        if let Some(p) = &site.package {
            value["qualifier"] = json!(p);
        }
        if site.dynamic {
            value["dynamic"] = json!(true);
        }
        if site.self_invocant {
            value["selfInvocant"] = json!(true);
        }
        if let Some((class, sub)) = &site.constructed {
            value["constructed"] = json!([class, sub]);
        }
        if let Some(key) = &site.self_field {
            value["selfField"] = json!(key);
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

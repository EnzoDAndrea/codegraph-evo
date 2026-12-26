// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper to build the graph from the new HCL model,
//   with comment syntax, path normalisation and Terraform meta references.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the HCL model to CodeGraph nodes and edges.
//!
//! the file is a Class node (`hcl_kind file`) containing one Function
//! per Terraform entity, named by its address. Sites are explicit unresolved call sites
//! of their entity (or of the file): Terraform addresses resolve per directory in the
//! cross-file bindings (`hcl_bindings`, reason `module_scope`); `count`/`each`/`self`/
//! `path`/`terraform` are `meta`, function calls `builtin_function`.

use crate::extractor::HclIR;
use codegraph::{CodeGraph, EdgeType, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use codegraph_parser_api::{with_embedding_text, CommentSyntax};

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["#", "//"], block: &[("/*", "*/")] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

const META: &[&str] = &["count", "each", "self", "path", "terraform"];

/// Lexical normalization of a path (`a/b/../c` → `a/c`).
fn normalize(path: &Path) -> String {
    let mut out = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out.to_string_lossy().into_owned()
}

pub(crate) fn ir_to_graph(ir: &HclIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                .with("path", path.clone())
                .with("language", "hcl")
                .with("line_count", ir.module.line_count as i64),
        )
        .map_err(graph_error)?;
    let holder = graph
        .add_node(
            NodeType::Class,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                // the file name, never its path (the module is the directory)
                .with("qualified_name", file_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| ir.module.name.clone()))
                .with("path", path.clone())
                .with("language", "hcl")
                .with("hcl_kind", "file")
                .with("hcl_terraform", ir.terraform)
                .with("line_start", 1i64)
                .with("line_end", ir.module.line_count.max(1) as i64),
        )
        .map_err(graph_error)?;
    graph.add_edge(file_id, holder, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;

    let mut ids = Vec::with_capacity(model.entities.len());
    for entity in &model.entities {
        let mut props = PropertyMap::new()
            // the simple name and the Terraform address; `hcl_address` + directory is the
            // identity the resolver reads
            .with("name", entity.name.clone())
            .with("qualified_name", entity.address.clone())
            .with("path", path.clone())
            .with("language", "hcl")
            .with("hcl_kind", entity.kind)
            .with("hcl_address", entity.address.clone())
            .with("visibility", "public")
            .with("signature", entity.address.clone())
            .with("line_start", entity.line_start as i64)
            .with("line_end", entity.line_end as i64)
            .with("hcl_start_byte", entity.start_byte as i64)
            .with("parent_class", ir.module.name.clone());
        if let Some(source) = &entity.source {
            props = props.with("hcl_module_source", source.clone());
        }
        let props = with_embedding_text(props, &ir.source, entity.line_start, entity.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        graph.add_edge(holder, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        ids.push(id);
    }

    // HCL-001: a `module` block with a static `source` imports that module: an Imports edge of the file to a
    // Module node named by the source as written (`terraform-aws-modules/vpc/aws`, `../_user_data`); a local
    // source also records the directory it names.
    let mut imports = Vec::new();
    let mut modules: HashMap<String, codegraph::NodeId> = HashMap::new();
    for entity in model.entities.iter().filter(|e| e.kind == "module") {
        let Some(source) = entity.source.as_ref().filter(|s| !s.trim().is_empty()) else { continue };
        if modules.contains_key(source) {
            continue;
        }
        let local = source.starts_with("./") || source.starts_with("../");
        let mut props = PropertyMap::new()
            .with("name", source.clone())
            .with("is_external", (!local).to_string())
            .with("hcl_module_source", source.clone());
        if local {
            if let Some(dir) = file_path.parent() {
                props = props.with("resolved_path", normalize(&dir.join(source)));
            }
        }
        let id = graph.add_node(NodeType::Module, props).map_err(graph_error)?;
        graph
            .add_edge(file_id, id, EdgeType::Imports, PropertyMap::new().with("hcl_module", entity.name.clone()))
            .map_err(graph_error)?;
        modules.insert(source.clone(), id);
        imports.push(id);
    }

    let mut unresolved: HashMap<codegraph::NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    for site in &model.sites {
        let caller = site.caller.map_or(holder, |c| ids[c]);
        let reason = if site.kind == "call" {
            "builtin_function"
        } else if !ir.terraform {
            "not_terraform"
        } else if META.contains(&site.name.as_str()) {
            "meta"
        } else {
            "module_scope"
        };
        let callee = format!("{}{}", site.name, site.steps.concat());
        let value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start_byte), "callee": callee, "rawCallee": site.name,
                          "kind": site.kind, "steps": site.steps, "line": site.line, "startByte": site.start_byte,
                          "endByte": site.end_byte, "reason": reason, "isDirect": true, "resolutionStatus": "unresolved"});
        let entry = unresolved.entry(caller).or_default();
        if !entry.0.contains(&callee) {
            entry.0.push(callee.clone());
        }
        entry.1.push(value);
    }
    for (caller, (names, sites)) in unresolved {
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
        functions: ids,
        classes: vec![holder],
        traits: Vec::new(),
        imports,
        parse_time: Duration::ZERO,
        line_count: ir.module.line_count,
        byte_count: 0,
    })
}

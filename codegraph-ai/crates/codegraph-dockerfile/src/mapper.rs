// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps stages and instructions to Variable nodes with
//   docker_kind, from/copy_from and defines properties, with Contains edges and stage reference edges, instead of
//   Function nodes per directive.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper for converting CodeIR to CodeGraph nodes and edges.
//!
//! Each Dockerfile directive becomes a `Function` node attached to the file via
//! a `Contains` edge. The IaC security scanner queries these function nodes and
//! matches their `body_prefix` against rule patterns.

use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

pub(crate) fn ir_to_graph(
    docker: &crate::extractor::DockerIR,
    graph: &mut CodeGraph,
    file_path: &Path,
) -> Result<FileInfo, ParserError> {
    let mut node_map: HashMap<String, NodeId> = HashMap::new();
    let ir = &docker.ir;
    let function_ids = Vec::new();
    let class_ids = Vec::new();
    let trait_ids = Vec::new();
    let import_ids = Vec::new();

    // Create file/module node
    let file_id = if let Some(ref module) = ir.module {
        let mut props = PropertyMap::new()
            .with("name", module.name.clone())
            .with("path", module.path.clone())
            .with("language", module.language.clone())
            .with("line_count", module.line_count as i64);

        if let Some(ref doc) = module.doc_comment {
            props = props.with("doc", doc.clone());
        }

        let id = graph
            .add_node(NodeType::CodeFile, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        node_map.insert(module.name.clone(), id);
        id
    } else {
        let name = file_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Dockerfile")
            .to_string();
        let props = PropertyMap::new()
            .with("name", name.clone())
            .with("path", file_path.display().to_string())
            .with("language", "dockerfile");

        let id = graph
            .add_node(NodeType::CodeFile, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        node_map.insert(name, id);
        id
    };

    // stages and instructions are Variable nodes.
    let path = file_path.display().to_string();
    let mut ids = Vec::with_capacity(docker.entries.len());
    for entry in &docker.entries {
        let mut props = PropertyMap::new()
            .with("name", entry.name.clone())
            .with("path", path.clone())
            .with("language", "dockerfile")
            .with("signature", entry.signature.clone())
            .with("docker_kind", entry.kind)
            .with("line_start", entry.line_start as i64)
            .with("line_end", entry.line_end as i64);
        if let Some(ref body) = entry.body_prefix {
            props = props.with("body_prefix", body.clone());
        }
        if !entry.defines.is_empty() {
            props = props.with("docker_defines", entry.defines.clone());
        }
        if let Some(ref from) = entry.from {
            props = props.with("docker_from", from.clone());
        }
        if let Some(ref from) = entry.copy_from {
            props = props.with("docker_copy_from", from.clone());
        }
        let id = graph
            .add_node(NodeType::Variable, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        ids.push(id);
    }
    for (entry, &id) in docker.entries.iter().zip(ids.iter()) {
        let container = entry.parent.map_or(file_id, |parent| ids[parent]);
        graph
            .add_edge(container, id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    for &(source, target) in &docker.references {
        graph
            .add_edge(ids[source], ids[target], EdgeType::References, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    let line_count = if let Some(ref module) = ir.module {
        module.line_count
    } else {
        0
    };

    Ok(FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions: function_ids,
        classes: class_ids,
        traits: trait_ids,
        imports: import_ids,
        parse_time: Duration::ZERO,
        line_count,
        byte_count: 0,
    })
}

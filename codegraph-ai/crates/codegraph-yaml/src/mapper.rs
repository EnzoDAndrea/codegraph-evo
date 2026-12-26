// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps each YAML pair to a Variable node contained by its
//   enclosing pair or file, and aliases to References edges.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper for converting YAML IR to CodeGraph nodes and edges
//!
//! pairs become `Variable` nodes contained by their
//! nearest enclosing pair (or the file); aliases become `References` edges.

use codegraph::{CodeGraph, EdgeType, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use std::path::Path;
use std::time::Duration;

use crate::extractor::YamlIR;

pub(crate) fn ir_to_graph(
    ir: &YamlIR,
    graph: &mut CodeGraph,
    file_path: &Path,
) -> Result<FileInfo, ParserError> {
    let module = &ir.module;
    let mut props = PropertyMap::new()
        .with("name", module.name.clone())
        .with("path", module.path.clone())
        .with("language", module.language.clone())
        .with("line_count", module.line_count as i64);
    if let Some(ref doc) = module.doc_comment {
        props = props.with("doc", doc.clone());
    }
    let file_id = graph
        .add_node(NodeType::CodeFile, props)
        .map_err(|e| ParserError::GraphError(e.to_string()))?;

    let path = file_path.display().to_string();
    let mut pair_ids = Vec::with_capacity(ir.pairs.len());
    for pair in &ir.pairs {
        let mut props = PropertyMap::new()
            .with("name", pair.name.clone())
            .with("key", pair.key.clone())
            .with("path", path.clone())
            .with("signature", pair.signature.clone())
            .with("line_start", pair.line_start as i64)
            .with("line_end", pair.line_end as i64)
            .with("value_kind", pair.value_kind)
            .with("yaml_document", pair.document as i64);
        if let Some(kind) = pair.key_kind {
            props = props.with("yaml_key_kind", kind);
        }
        if let Some(ref anchor) = pair.anchor {
            props = props.with("yaml_anchor", anchor.clone());
        }
        if !pair.unresolved_aliases.is_empty() {
            props = props.with("yaml_unresolved_aliases", pair.unresolved_aliases.clone());
        }
        if let Some(ref body) = pair.body_prefix {
            props = props.with("body_prefix", body.clone());
        }

        let pair_id = graph
            .add_node(NodeType::Variable, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        let container = pair.parent.map_or(file_id, |parent| pair_ids[parent]);
        graph
            .add_edge(container, pair_id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        pair_ids.push(pair_id);
    }

    for reference in &ir.references {
        let props = PropertyMap::new()
            .with("alias", reference.alias.clone())
            .with("line", reference.line as i64);
        graph
            .add_edge(pair_ids[reference.source], pair_ids[reference.target], EdgeType::References, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    Ok(FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions: Vec::new(),
        classes: Vec::new(),
        traits: Vec::new(),
        imports: Vec::new(),
        parse_time: Duration::ZERO,
        line_count: module.line_count,
        byte_count: 0,
    })
}

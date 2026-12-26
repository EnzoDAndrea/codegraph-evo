// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps rules, at-rules, keyframes and custom properties to
//   Variable nodes with css_kind and var references, contained by their parent entry or the file.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper for converting CodeIR to CodeGraph nodes and edges

use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

pub(crate) fn ir_to_graph(
    css: &crate::extractor::CssIR,
    graph: &mut CodeGraph,
    file_path: &Path,
) -> Result<FileInfo, ParserError> {
    let ir = &css.ir;
    let mut node_map: HashMap<String, NodeId> = HashMap::new();
    let function_ids = Vec::new();
    let class_ids = Vec::new();
    let trait_ids = Vec::new();
    let mut import_ids = Vec::new();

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
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        let props = PropertyMap::new()
            .with("name", name.clone())
            .with("path", file_path.display().to_string())
            .with("language", "css");

        let id = graph
            .add_node(NodeType::CodeFile, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        node_map.insert(name, id);
        id
    };

    // rules, at-rules, keyframes and custom properties are
    // Variable nodes; nodes first, then Contains (a parent always precedes, but
    // keep one ordering rule across config/style languages).
    let path = file_path.display().to_string();
    let mut entry_ids = Vec::with_capacity(css.entries.len());
    for entry in &css.entries {
        let mut props = PropertyMap::new()
            .with("name", entry.name.clone())
            .with("path", path.clone())
            .with("language", "css")
            .with("signature", entry.name.clone())
            .with("css_kind", entry.kind)
            .with("line_start", entry.line_start as i64)
            .with("line_end", entry.line_end as i64);
        if !entry.var_refs.is_empty() {
            props = props.with("css_var_refs", entry.var_refs.clone());
        }
        if let Some(ref body) = entry.body_prefix {
            props = props.with("body_prefix", body.clone());
        }
        let id = graph
            .add_node(NodeType::Variable, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        entry_ids.push(id);
    }
    for (entry, &id) in css.entries.iter().zip(entry_ids.iter()) {
        let container = entry.parent.map_or(file_id, |parent| entry_ids[parent]);
        graph
            .add_edge(container, id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // Module nodes have their own map: an import never binds to a style entry.
    node_map.clear();
    for import in &ir.imports {
        let imported_module = &import.imported;

        let import_id = if let Some(&existing_id) = node_map.get(imported_module) {
            existing_id
        } else {
            let props = PropertyMap::new()
                .with("name", imported_module.clone())
                .with("is_external", "true");

            let id = graph
                .add_node(NodeType::Module, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            node_map.insert(imported_module.clone(), id);
            id
        };

        import_ids.push(import_id);

        graph
            .add_edge(file_id, import_id, EdgeType::Imports, PropertyMap::new())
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

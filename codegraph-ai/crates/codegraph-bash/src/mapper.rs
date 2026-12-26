// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds ir_to_graph_with_evidence and unsupported_dialect for
//   graph building with evidence and for unsupported shell dialects.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper for converting CodeIR to CodeGraph nodes and edges

use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{CodeIR, FileInfo, ParserError};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

pub(crate) fn ir_to_graph(
    ir: &CodeIR,
    graph: &mut CodeGraph,
    file_path: &Path,
) -> Result<FileInfo, ParserError> {
    ir_to_graph_with_evidence(ir, graph, file_path, None)
}

pub(crate) fn ir_to_graph_with_evidence(
    ir: &CodeIR,
    graph: &mut CodeGraph,
    file_path: &Path,
    evidence: Option<&crate::evidence::Evidence>,
) -> Result<FileInfo, ParserError> {
    let mut node_map: HashMap<String, NodeId> = HashMap::new();
    let mut function_ids = Vec::new();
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
            .with("language", "bash");

        let id = graph
            .add_node(NodeType::CodeFile, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        node_map.insert(name, id);
        id
    };

    for func in &ir.functions {
        let mut props = PropertyMap::new()
            .with("name", func.name.clone())
            .with("path", file_path.display().to_string())
            .with("signature", func.signature.clone())
            .with("visibility", func.visibility.clone())
            .with("line_start", func.line_start as i64)
            .with("line_end", func.line_end as i64)
            .with("is_async", func.is_async)
            .with("is_static", func.is_static)
            .with("is_abstract", func.is_abstract);

        if let Some(ref doc) = func.doc_comment {
            props = props.with("doc", doc.clone());
        }
        if let Some(ref body) = func.body_prefix {
            props = props.with("body_prefix", body.clone());
        }
        if !func.parameters.is_empty() {
            let param_names: Vec<String> = func.parameters.iter().map(|p| p.name.clone()).collect();
            props = props.with("parameters", param_names);
        }
        if let Some(ref complexity) = func.complexity {
            props = props
                .with("complexity", complexity.cyclomatic_complexity as i64)
                .with("complexity_grade", complexity.grade().to_string())
                .with("complexity_branches", complexity.branches as i64)
                .with("complexity_loops", complexity.loops as i64)
                .with(
                    "complexity_logical_ops",
                    complexity.logical_operators as i64,
                )
                .with("complexity_nesting", complexity.max_nesting_depth as i64)
                .with(
                    "complexity_exceptions",
                    complexity.exception_handlers as i64,
                )
                .with("complexity_early_returns", complexity.early_returns as i64);
        }

        let func_id = graph
            .add_node(NodeType::Function, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        node_map.insert(func.name.clone(), func_id);
        function_ids.push(func_id);

        graph
            .add_edge(file_id, func_id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    if let Some(evidence) = evidence {
        for (index, declaration) in evidence.functions.iter().enumerate() {
            if let Some(parent) = declaration.parent {
                let edges: Vec<_> = graph
                    .iter_edges()
                    .filter(|(_, e)| {
                        e.edge_type == EdgeType::Contains
                            && e.source_id == file_id
                            && e.target_id == function_ids[index]
                    })
                    .map(|(id, _)| id)
                    .collect();
                for id in edges {
                    graph
                        .delete_edge(id)
                        .map_err(|e| ParserError::GraphError(e.to_string()))?;
                }
                graph
                    .add_edge(
                        function_ids[parent],
                        function_ids[index],
                        EdgeType::Contains,
                        PropertyMap::new(),
                    )
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            }
        }
    }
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

        let edge_props = PropertyMap::new();
        graph
            .add_edge(file_id, import_id, EdgeType::Imports, edge_props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    if let Some(evidence) = evidence {
        crate::evidence::map_calls(ir, evidence, graph, file_path, &function_ids)?;
        // what this file can do to a script that sources it
        if let Some(events) = crate::evidence::binding_events(evidence) {
            let props = graph.get_node(file_id).map_err(|e| ParserError::GraphError(e.to_string()))?.properties.clone().with("bash_binding_events", events);
            graph.update_node_properties(file_id, props).map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }
    for call in ir.calls.iter().filter(|_| evidence.is_none()) {
        if let Some(&caller_id) = node_map.get(&call.caller) {
            if let Some(&callee_id) = node_map.get(&call.callee) {
                let edge_props = PropertyMap::new()
                    .with("call_site_line", call.call_site_line as i64)
                    .with("is_direct", call.is_direct);

                graph
                    .add_edge(caller_id, callee_id, EdgeType::Calls, edge_props)
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            }
        }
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

/// the file node of a script in a dialect the Bash grammar does not
/// cover; no symbols are modeled.
pub(crate) fn unsupported_dialect(
    graph: &mut CodeGraph,
    file_path: &Path,
    source: &str,
    dialect: &str,
) -> Result<FileInfo, ParserError> {
    let name = file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string();
    let line_count = source.lines().count();
    let props = PropertyMap::new()
        .with("name", name)
        .with("path", file_path.display().to_string())
        .with("language", "bash")
        .with("line_count", line_count as i64)
        .with("dialect", dialect)
        .with("parse_status", "unsupported_dialect");
    let file_id = graph.add_node(NodeType::CodeFile, props).map_err(|e| ParserError::GraphError(e.to_string()))?;
    Ok(FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions: Vec::new(),
        classes: Vec::new(),
        traits: Vec::new(),
        imports: Vec::new(),
        parse_time: Duration::ZERO,
        line_count,
        byte_count: 0,
    })
}

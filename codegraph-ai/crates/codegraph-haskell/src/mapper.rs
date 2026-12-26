// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps modules, types, classes, instances and bindings from the
//   new model, with in-file Calls edges and unresolved sites for imported names.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Haskell model to CodeGraph nodes and edges.
//!
//! the module, types, classes and instances are Class nodes; top-level,
//! class, default, instance and local bindings Function nodes contained by their parent;
//! imports are Imports of the module named (with the import list for the cross-file
//! resolver). Sites resolved in the file become Calls edges, the rest explicit unresolved
//! sites (`imported` ones are resolved by `haskell_bindings`).

use crate::extractor::HaskellIR;
use codegraph::{CodeGraph, EdgeType, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use codegraph_parser_api::{leading_comment, with_embedding_text, CommentSyntax};

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["--"], block: &[("{-", "-}")] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &HaskellIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let module_name = ir.module.name.clone();
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            PropertyMap::new()
                .with("name", module_name.clone())
                .with("path", ir.module.path.clone())
                .with("language", "haskell")
                .with("line_count", ir.module.line_count as i64),
        )
        .map_err(graph_error)?;
    let mut module_props = PropertyMap::new()
        .with("name", module_name.clone())
        .with("qualified_name", module_name.clone())
        .with("path", path.clone())
        .with("language", "haskell")
        .with("haskell_kind", "module")
        .with("haskell_imports", serde_json::to_string(&model.imports).unwrap())
        .with("line_start", 1i64)
        .with("line_end", ir.module.line_count.max(1) as i64);
    if let Some(exports) = &model.exports {
        module_props = module_props.with("haskell_exports", serde_json::to_string(exports).unwrap());
    }
    let module_id = graph.add_node(NodeType::Class, module_props).map_err(graph_error)?;
    graph.add_edge(file_id, module_id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;

    let mut ids = Vec::with_capacity(model.decls.len());
    let mut functions = Vec::new();
    let mut classes = vec![module_id];
    for decl in &model.decls {
        let node_type = if decl.is_type() { NodeType::Class } else { NodeType::Function };
        let qualified = match decl.parent {
            Some(p) if model.decls[p].is_type() => format!("{module_name}.{}.{}", model.decls[p].name, decl.name),
            Some(p) => format!("{}.{}", graph.get_node(ids[p]).map_err(graph_error)?.properties.get_string("qualified_name").unwrap_or(""), decl.name),
            None => format!("{module_name}.{}", decl.name),
        };
        let parent_name = decl.parent.map_or(module_name.clone(), |p| model.decls[p].name.clone());
        let mut props = PropertyMap::new()
            .with("name", decl.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", "haskell")
            .with("haskell_kind", decl.kind)
            .with("visibility", "public")
            .with("line_start", decl.line_start as i64)
            .with("line_end", decl.line_end as i64)
            .with("haskell_name_byte", decl.name_byte as i64)
            .with("parent_class", parent_name);
        if let Some(signature) = &decl.signature {
            props = props.with("signature", signature.clone());
        }
        if decl.alternative {
            props = props.with("haskell_alternative", true);
        }
        if let Some(params) = decl.params {
            props = props.with("haskell_params", params as i64);
        }
        if !decl.fields.is_empty() {
            props = props.with("haskell_fields", decl.fields.clone());
        }
        if !decl.constructors.is_empty() {
            props = props.with("haskell_constructors", decl.constructors.clone());
            let fields: serde_json::Map<String, serde_json::Value> = decl.constructor_fields.iter().map(|(c, f)| (c.clone(), json!(f))).collect();
            props = props.with("haskell_constructor_fields", serde_json::Value::Object(fields).to_string());
        }
        if !decl.methods.is_empty() {
            props = props.with("haskell_methods", decl.methods.clone());
        }
        // derived classes and pragmas
        if !decl.annotations.is_empty() {
            let element = if decl.is_type() { "type" } else { "function" };
            let uses: Vec<serde_json::Value> =
                decl.annotations.iter().map(|(name, kind)| json!({"element": element, "annotation": name, "kind": kind})).collect();
            props = props.with("annotation_uses", serde_json::to_string(&uses).unwrap());
        }
        if let Some(complexity) = &decl.complexity {
            props = props
                .with("complexity", complexity.cyclomatic_complexity as i64)
                .with("complexity_grade", complexity.grade().to_string())
                .with("complexity_branches", complexity.branches as i64)
                .with("complexity_loops", complexity.loops as i64)
                .with("complexity_logical_ops", complexity.logical_operators as i64)
                .with("complexity_nesting", complexity.max_nesting_depth as i64)
                .with("complexity_exception_handlers", complexity.exception_handlers as i64);
        }
        let props = if node_type == NodeType::Function {
            // The doc comment is above the type signature, which may precede the equations.
            let props = with_embedding_text(props, &ir.source, decl.line_start, decl.line_end, &COMMENTS);
            match leading_comment(&ir.source, decl.doc_line, &COMMENTS) {
                Some(doc) if decl.doc_line < decl.line_start => props.with("doc", doc),
                _ => props,
            }
        } else {
            props
        };
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        let parent = decl.parent.map_or(module_id, |p| ids[p]);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        if decl.is_type() {
            classes.push(id);
        } else {
            functions.push(id);
        }
        ids.push(id);
    }

    let mut import_ids = Vec::new();
    for import in &model.imports {
        let target = graph
            .add_node(NodeType::Module, PropertyMap::new().with("name", import.module.clone()).with("is_external", "true").with("language", "haskell"))
            .map_err(graph_error)?;
        import_ids.push(target);
        let mut props = PropertyMap::new().with("import_line", import.line as i64).with("haskell_qualified", import.qualified).with("haskell_hiding", import.hiding);
        if let Some(alias) = &import.alias {
            props = props.with("alias", alias.clone());
        }
        graph.add_edge(module_id, target, EdgeType::Imports, props).map_err(graph_error)?;
    }

    let mut unresolved: HashMap<codegraph::NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    for site in &model.sites {
        let caller = site.caller.map_or(module_id, |c| ids[c]);
        let site_id = format!("{path}:{}:{}", site.line, site.start_byte);
        let callee = match &site.qualifier {
            Some(q) => format!("{q}.{}", site.name),
            None => site.name.clone(),
        };
        if !site.wildcards.is_empty() {
            // `C{..}` of a constructor of another file may bind the name: the cross-file
            // bindings decide, with the resolution past the wildcards as fallback.
            let fallback = match site.resolution {
                Ok(target) => json!({"node": ids[target], "local": model.decls[target].kind == "local"}),
                Err(reason) => json!({"reason": reason}),
            };
            let value = json!({"callSiteId": site_id, "callee": callee, "rawCallee": site.name, "qualifier": site.qualifier,
                              "kind": site.kind, "arity": site.args, "line": site.line, "column": column(&ir.source, site.start_byte), "startByte": site.start_byte,
                              "endByte": site.end_byte, "reason": "record_wildcard", "wildcards": site.wildcards,
                              "fallback": fallback, "isDirect": true, "resolutionStatus": "unresolved"});
            let entry = unresolved.entry(caller).or_default();
            if !entry.0.contains(&callee) {
                entry.0.push(callee.clone());
            }
            entry.1.push(value);
            continue;
        }
        match site.resolution {
            Ok(target) => {
                let local = model.decls[target].kind == "local";
                let mut props = PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", if local { "haskell_local_v1" } else { "haskell_module_v1" })
                    .with("resolved_by", if local { "haskell_local" } else { "haskell_module" })
                    .with("is_direct", "true")
                    .with("call_site_callee", site.name.clone())
                    .with("call_site_kind", site.kind)
                    .with("call_site_arity", site.args as i64)
                    .with("call_site_id", site_id)
                    .with("call_site_line", site.line as i64)
                    .with("call_site_column", column(&ir.source, site.start_byte) as i64)
                    .with("call_site_start_byte", site.start_byte as i64)
                    .with("call_site_end_byte", site.end_byte as i64);
                if let Some(q) = &site.qualifier {
                    props = props.with("call_site_qualifier", q.clone());
                }
                graph.add_edge(caller, ids[target], EdgeType::Calls, props).map_err(graph_error)?;
            }
            Err(reason) => {
                let value = json!({"callSiteId": site_id, "callee": callee, "rawCallee": site.name, "qualifier": site.qualifier,
                                  "kind": site.kind, "arity": site.args, "line": site.line, "column": column(&ir.source, site.start_byte), "startByte": site.start_byte,
                                  "endByte": site.end_byte, "reason": reason, "isDirect": true, "resolutionStatus": "unresolved"});
                let entry = unresolved.entry(caller).or_default();
                if !entry.0.contains(&callee) {
                    entry.0.push(callee.clone());
                }
                entry.1.push(value);
            }
        }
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
        functions,
        classes,
        traits: Vec::new(),
        imports: import_ids,
        parse_time: Duration::ZERO,
        line_count: ir.module.line_count,
        byte_count: 0,
    })
}

/// the column (from 0) of a byte of the source.
fn column(source: &str, byte: usize) -> usize {
    let byte = byte.min(source.len());
    byte - source.as_bytes()[..byte].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1)
}

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper to build the graph from the new Dart model
//   and comment syntax; adds tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Dart model to CodeGraph nodes and edges.
//!
//! types are Class nodes, callables Function nodes; in-file
//! resolved sites become Calls edges, the rest explicit unresolved call sites for the
//! cross-file resolver; supertypes declared in the file become Extends/Implements.

use crate::extractor::DartIR;
use crate::model::Target;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use codegraph_parser_api::{with_embedding_text, CommentSyntax};

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["//"], block: &[("/*", "*/")] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &DartIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                .with("path", ir.module.path.clone())
                .with("language", "dart")
                .with("line_count", ir.module.line_count as i64)
                .with("dart_top_level_names", model.top_level_names.clone()),
        )
        .map_err(graph_error)?;

    let mut ids = Vec::with_capacity(model.decls.len());
    let mut functions = Vec::new();
    let mut classes = Vec::new();
    for (index, decl) in model.decls.iter().enumerate() {
        let node_type = if decl.is_type() { NodeType::Class } else { NodeType::Function };
        let owner = decl.parent.filter(|p| model.decls[*p].is_type()).map(|p| model.decls[p].name.clone());
        let qualified = match (&owner, decl.kind) {
            (Some(_), "constructor" | "factory") => decl.name.clone(),
            (Some(owner), _) => format!("{owner}.{}", decl.name),
            (None, _) => decl.name.clone(),
        };
        let mut props = PropertyMap::new()
            .with("name", decl.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", "dart")
            .with("dart_kind", decl.kind)
            .with("signature", decl.signature.clone())
            .with("visibility", if decl.name.starts_with('_') || decl.name.contains("._") { "private" } else { "public" })
            .with("line_start", decl.line_start as i64)
            .with("line_end", decl.line_end as i64)
            .with("is_static", decl.is_static);
        if let Some(owner) = owner {
            props = props.with("parent_class", owner);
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
        if !decl.annotations.is_empty() {
            let list: Vec<serde_json::Value> = decl.annotations.iter().map(|(element, annotation)| serde_json::json!({"element": element, "annotation": annotation})).collect();
            props = props.with("annotation_uses", serde_json::Value::Array(list).to_string());
        }
        let props = if node_type == NodeType::Function { with_embedding_text(props, &ir.source, decl.line_start, decl.line_end, &COMMENTS) } else { props };
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        if decl.is_type() { classes.push(id) } else { functions.push(id) }
        ids.push(id);
        let _ = index;
    }
    for (decl, &id) in model.decls.iter().zip(&ids) {
        let container = decl.parent.map_or(file_id, |p| ids[p]);
        graph.add_edge(container, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    // Directives → Imports of the URI module (resolved to files across files).
    let mut modules: HashMap<String, NodeId> = HashMap::new();
    let mut import_ids = Vec::new();
    for directive in &model.directives {
        let module = match modules.get(&directive.uri) {
            Some(&id) => id,
            None => {
                let id = graph
                    .add_node(NodeType::Module, PropertyMap::new().with("name", directive.uri.clone()).with("is_external", "true").with("language", "dart"))
                    .map_err(graph_error)?;
                modules.insert(directive.uri.clone(), id);
                id
            }
        };
        import_ids.push(module);
        let mut props = PropertyMap::new().with("dart_directive", directive.kind).with("import_line", directive.line as i64);
        if let Some(prefix) = &directive.prefix {
            props = props.with("alias", prefix.clone());
        }
        if !directive.show.is_empty() {
            props = props.with("dart_show", directive.show.clone());
        }
        if !directive.hide.is_empty() {
            props = props.with("dart_hide", directive.hide.clone());
        }
        if directive.conditional {
            props = props.with("dart_conditional", true);
        }
        graph.add_edge(file_id, module, EdgeType::Imports, props).map_err(graph_error)?;
    }

    // Supertypes declared in this file; the others stay as unresolved type references.
    let mut unresolved_types: HashMap<NodeId, Vec<serde_json::Value>> = HashMap::new();
    for supertype in &model.supertypes {
        let targets: Vec<usize> = (0..model.decls.len())
            .filter(|&i| model.decls[i].parent.is_none() && model.decls[i].is_type() && model.decls[i].name == supertype.name)
            .collect();
        let edge = if supertype.relation == "implements" { EdgeType::Implements } else { EdgeType::Extends };
        match (supertype.prefix.as_ref(), targets.as_slice()) {
            (None, [target]) => {
                graph
                    .add_edge(ids[supertype.decl], ids[*target], edge, PropertyMap::new().with("dart_relation", supertype.relation).with("ref_line", supertype.line as i64))
                    .map_err(graph_error)?;
            }
            _ => unresolved_types.entry(ids[supertype.decl]).or_default().push(json!({
                "name": supertype.name, "prefix": supertype.prefix, "relation": supertype.relation, "line": supertype.line})),
        }
    }
    for (id, refs) in unresolved_types {
        let node = graph.get_node(id).map_err(graph_error)?;
        let props = node.properties.clone().with("dart_unresolved_supertypes", serde_json::to_string(&refs).unwrap());
        graph.update_node_properties(id, props).map_err(graph_error)?;
    }

    // Call sites.
    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    for site in &model.sites {
        let caller = site.caller.map_or(file_id, |c| ids[c]);
        let site_id = format!("{path}:{}:{}", site.line, site.start_byte);
        let (target_kind, target_name) = match &site.target {
            Target::None => ("none", None),
            Target::This => ("this", None),
            Target::Super => ("super", None),
            Target::Name(n) => ("identifier", Some(n.clone())),
            Target::Prefixed(p, n) => ("prefixed", Some(format!("{p}.{n}"))),
            Target::Expression => ("expression", None),
            Target::Cascade => ("cascade", None),
            Target::Shorthand => ("shorthand", None),
        };
        match site.resolution {
            Ok(target) => {
                let props = PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", "dart_lexical_v1")
                    .with("resolved_by", "dart_lexical_scope")
                    .with("is_direct", "true")
                    .with("call_site_kind", site.kind)
                    .with("call_site_target", target_kind)
                    .with("call_site_callee", site.name.clone())
                    .with("call_site_id", site_id)
                    .with("call_site_line", site.line as i64)
                    .with("call_site_start_byte", site.start_byte as i64)
                    .with("call_site_end_byte", site.end_byte as i64);
                graph.add_edge(caller, ids[target], EdgeType::Calls, props).map_err(graph_error)?;
            }
            Err(reason) => {
                let direct = !matches!(reason, "function_value" | "shadowed_binding" | "unknown_receiver" | "imported_receiver");
                let value = json!({"callSiteId": site_id, "callee": site.name, "rawCallee": site.name, "line": site.line,
                                  "startByte": site.start_byte, "endByte": site.end_byte, "kind": site.kind,
                                  "target": target_kind, "targetName": target_name, "reason": reason,
                                  "isDirect": direct, "resolutionStatus": "unresolved"});
                let entry = unresolved.entry(caller).or_default();
                if direct && !entry.0.contains(&site.name) {
                    entry.0.push(site.name.clone());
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

    // typedefs as Type nodes, searchable by name. Added after in-file resolution and outside `ids`; no
    // `dart_kind`, so the cross-file resolver (dart_bindings) never takes them as declarations: the typedef name
    // stays an opaque library name (`dart_top_level_names`) exactly as before.
    for typedef in &model.typedefs {
        let props = PropertyMap::new()
            .with("name", typedef.name.clone())
            .with("qualified_name", typedef.name.clone())
            .with("path", path.clone())
            .with("language", "dart")
            .with("dart_declaration_kind", "typedef")
            .with("signature", typedef.signature.clone())
            .with("visibility", if typedef.name.starts_with('_') { "private" } else { "public" })
            .with("line_start", typedef.line_start as i64)
            .with("line_end", typedef.line_end as i64)
            .with("references_tracked", false);
        let id = graph.add_node(NodeType::Type, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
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

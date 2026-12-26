// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper to build graph nodes from the Fortran
//   model: modules as Class nodes, programs and procedures as Function nodes, USE/INCLUDE imports, resolved Calls
//   edges and unresolved call sites.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Fortran model to CodeGraph nodes and edges.
//!
//! modules, submodules and block data are Class nodes; programs,
//! subroutines, functions and separate module procedures Function nodes, contained by the
//! file or by their host unit; USE and INCLUDE are Imports; sites resolved in the file
//! (host association) become Calls edges, the others explicit unresolved call sites with
//! the lookup chain `fortran_bindings` evaluates across files.

use crate::extractor::FortranIR;
use crate::model::module_entities;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use codegraph_parser_api::{with_embedding_text, CommentSyntax};

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["!"], block: &[] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &FortranIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let form = match model.form {
        Some(crate::model::Form::Fixed) => "fixed",
        _ => "free",
    };
    let mut file_props = PropertyMap::new()
        .with("name", ir.module.name.clone())
        .with("path", ir.module.path.clone())
        .with("language", "fortran")
        .with("line_count", ir.module.line_count as i64)
        .with("fortran_source_form", form);
    if model.unparsed_statements > 0 {
        file_props = file_props.with("fortran_unparsed_statements", model.unparsed_statements as i64);
    }
    let file_id = graph.add_node(NodeType::CodeFile, file_props).map_err(graph_error)?;

    let mut ids: Vec<NodeId> = Vec::with_capacity(model.units.len());
    let (mut function_ids, mut class_ids) = (Vec::new(), Vec::new());
    for (index, u) in model.units.iter().enumerate() {
        let class = matches!(u.kind, "module" | "submodule" | "blockdata");
        let qualified = {
            let mut parts = vec![u.lc.clone()];
            let mut p = u.parent;
            while let Some(i) = p {
                parts.push(model.units[i].lc.clone());
                p = model.units[i].parent;
            }
            parts.reverse();
            parts.join("::")
        };
        let mut props = PropertyMap::new()
            .with("name", u.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", "fortran")
            .with("fortran_kind", u.kind)
            .with("fortran_name", u.lc.clone())
            .with("signature", u.signature.clone())
            .with("visibility", "public")
            .with("line_start", u.line_start as i64)
            .with("line_end", u.line_end as i64)
            .with("is_async", false)
            .with("is_static", false)
            .with("is_abstract", false);
        if u.parent.is_none() && !class {
            props = props.with("fortran_scope", "external");
        }
        if u.implicit {
            props = props.with("fortran_implicit_program", true);
        }
        if !u.entries.is_empty() {
            props = props.with("fortran_entries", u.entries.clone());
        }
        if !class && !u.args.is_empty() {
            props = props.with("fortran_dummies", crate::model::dummies(u));
        }
        if u.kind == "module" {
            props = props.with("fortran_entities", serde_json::to_string(&module_entities(model, index)).unwrap());
        }
        let node_type = if class { NodeType::Class } else { NodeType::Function };
        let props = if node_type == NodeType::Function { with_embedding_text(props, &ir.source, u.line_start, u.line_end, &COMMENTS) } else { props };
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        let parent = u.parent.map(|p| ids[p]).unwrap_or(file_id);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        ids.push(id);
        if class {
            class_ids.push(id);
        } else {
            function_ids.push(id);
        }
    }

    let mut import_ids = Vec::new();
    for (index, u) in model.units.iter().enumerate() {
        for use_ in &u.uses {
            let target = graph
                .add_node(NodeType::Module, PropertyMap::new().with("name", use_.module.clone()).with("is_external", "true").with("language", "fortran"))
                .map_err(graph_error)?;
            let mut props = PropertyMap::new()
                .with("fortran_directive", "use")
                .with("import_line", use_.line as i64)
                .with("fortran_scope_line", u.line_start as i64)
                .with("fortran_scope_name", u.lc.clone());
            if let Some(only) = &use_.only {
                props = props.with("fortran_only", only.clone());
            }
            if !use_.renames.is_empty() {
                props = props.with("fortran_renames", use_.renames.iter().map(|(l, r)| format!("{l}=>{r}")).collect::<Vec<_>>());
            }
            graph.add_edge(ids[index], target, EdgeType::Imports, props).map_err(graph_error)?;
            import_ids.push(target);
        }
    }
    for inc in &model.includes {
        let target = graph
            .add_node(NodeType::Module, PropertyMap::new().with("name", inc.path.clone()).with("is_external", "true").with("language", "fortran"))
            .map_err(graph_error)?;
        let props = PropertyMap::new()
            .with("fortran_directive", if inc.cpp { "cpp_include" } else { "include" })
            .with("import_line", inc.line as i64);
        let source = inc.unit.map(|u| ids[u]).unwrap_or(file_id);
        graph.add_edge(source, target, EdgeType::Imports, props).map_err(graph_error)?;
        import_ids.push(target);
    }

    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    let mut values: HashMap<NodeId, Vec<serde_json::Value>> = HashMap::new();
    for site in &model.sites {
        let caller = ids[site.unit];
        let site_id = format!("{path}:{}:{}", site.line, site.start);
        match &site.resolution {
            // a procedure of the file named, not called
            Ok(target) if site.kind == "value" => {
                let props = PropertyMap::new()
                    .with("reference_kind", "function_value")
                    .with("resolution_status", "resolved_static")
                    .with("resolver", "fortran_host_scope_v1")
                    .with("resolved_by", "fortran_host_scope_v1")
                    .with("reference_site_id", format!("{site_id}:value"))
                    .with("binding", site.lc.clone())
                    .with("line", site.line as i64)
                    .with("column", column(&ir.source, site.start) as i64)
                    .with("start_byte", site.start as i64)
                    .with("end_byte", site.end as i64);
                graph.add_edge(caller, ids[*target], EdgeType::References, props).map_err(graph_error)?;
            }
            Ok(target) => {
                let props = PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", "fortran_host_scope_v1")
                    .with("resolved_by", "fortran_host_scope")
                    .with("is_direct", "true")
                    .with("call_site_kind", site.kind)
                    .with("call_site_callee", site.lc.clone())
                    .with("call_site_id", site_id)
                    .with("call_site_line", site.line as i64)
                    .with("call_site_column", column(&ir.source, site.start) as i64)
                    .with("call_site_start_byte", site.start as i64)
                    .with("call_site_end_byte", site.end as i64);
                graph.add_edge(caller, ids[*target], EdgeType::Calls, props).map_err(graph_error)?;
            }
            Err(chain) => {
                let mut value = json!({"callSiteId": site_id, "callee": site.lc, "rawCallee": site.name, "kind": site.kind,
                                       "line": site.line, "column": column(&ir.source, site.start), "startByte": site.start, "endByte": site.end, "isDirect": true,
                                       "resolutionStatus": "unresolved"});
                if let Some(obj) = chain.as_object() {
                    for (k, v) in obj {
                        value[k] = v.clone();
                    }
                }
                if site.kind == "value" {
                    value["callSiteId"] = json!(format!("{}:value", value["callSiteId"].as_str().unwrap_or("")));
                    values.entry(caller).or_default().push(value);
                    continue;
                }
                let entry = unresolved.entry(caller).or_default();
                if !entry.0.contains(&site.lc) {
                    entry.0.push(site.lc.clone());
                }
                entry.1.push(value);
            }
        }
    }
    // the functions named as values, no calls
    for (caller, list) in values {
        let props = graph.get_node(caller).map_err(graph_error)?.properties.clone().with("function_value_sites", serde_json::to_string(&list).unwrap());
        graph.update_node_properties(caller, props).map_err(graph_error)?;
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

    // the member references `x%m(…)`, decided by `fortran_bindings` with the types of the repository
    let mut members: HashMap<NodeId, Vec<serde_json::Value>> = HashMap::new();
    for r in &model.member_refs {
        let ty = r.ty.as_ref().map(|(ty, found)| type_reference(model, ty, found));
        // without a type only `call` is known to be a call
        if ty.is_none() && r.kind != "call" {
            continue;
        }
        members.entry(ids[r.unit]).or_default().push(json!({"kind": r.kind, "names": r.names, "line": r.line, "startByte": r.start, "endByte": r.end, "type": ty}));
    }
    for (caller, refs) in members {
        let props = graph.get_node(caller).map_err(graph_error)?.properties.clone().with("fortran_member_refs", serde_json::to_string(&refs).unwrap());
        graph.update_node_properties(caller, props).map_err(graph_error)?;
    }

    // interface bodies, searchable by name. Added after every in-file resolution, outside `ids` and the
    // module entity tables; `fortran_bindings` skips `is_signature`, so no call targets them.
    for body in &model.interface_bodies {
        let mut parts = vec![body.lc.clone()];
        let mut p = body.host;
        while let Some(i) = p {
            parts.push(model.units[i].lc.clone());
            p = model.units[i].parent;
        }
        parts.reverse();
        let props = PropertyMap::new()
            .with("name", body.name.clone())
            .with("qualified_name", parts.join("::"))
            .with("path", path.clone())
            .with("language", "fortran")
            .with("fortran_kind", body.kind)
            .with("fortran_name", body.lc.clone())
            .with("fortran_interface", body.interface)
            .with("signature", body.signature.clone())
            .with("visibility", "public")
            .with("line_start", body.line_start as i64)
            .with("line_end", body.line_end as i64)
            .with("is_signature", true)
            .with("references_tracked", false);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        let parent = body.host.map(|h| ids[h]).unwrap_or(file_id);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    // derived types are Class nodes (`fortran_kind` `type`) contained by their host unit, outside
    // `ids` and the FileInfo classes (modules): never call targets. A base type of this file is an `Extends` edge;
    // otherwise its lookup chain is left to `fortran_bindings`.
    let qualified_in = |host: Option<usize>, lc: &str| {
        let mut parts = vec![lc.to_string()];
        let mut p = host;
        while let Some(i) = p {
            parts.push(model.units[i].lc.clone());
            p = model.units[i].parent;
        }
        parts.reverse();
        parts.join("::")
    };
    let mut type_ids = Vec::with_capacity(model.derived_types.len());
    for t in &model.derived_types {
        let mut props = PropertyMap::new()
            .with("name", t.name.clone())
            .with("qualified_name", qualified_in(t.host, &t.lc))
            .with("path", path.clone())
            .with("language", "fortran")
            .with("fortran_kind", "type")
            .with("fortran_name", t.lc.clone())
            .with("signature", t.signature.clone())
            .with("visibility", "public")
            .with("line_start", t.line_start as i64)
            .with("line_end", t.line_end as i64)
            .with("is_abstract", t.abstract_)
            .with("references_tracked", false);
        if let Some(base) = &t.extends {
            props = props.with("fortran_extends", base.clone());
        }
        if let Some(Err(chain)) = &t.base {
            match chain.get("steps") {
                Some(steps) => props = props.with("fortran_extends_steps", steps.to_string()),
                None => props = props.with("fortran_extends_unresolved", chain["reason"].as_str().unwrap_or("unresolved").to_string()),
            }
        }
        // the type-bound procedures and the components of a derived type, read by `fortran_bindings`
        if !t.procedures.is_empty() || !t.generics.is_empty() || !t.components.is_empty() {
            let components: Vec<serde_json::Value> = t.components.iter().zip(&t.component_types)
                .map(|((n, ty), found)| json!([n, type_reference(model, ty, found)])).collect();
            props = props.with("fortran_type_parts", json!({"procedures": t.procedures, "generics": t.generics, "components": components}).to_string());
        }
        let id = graph.add_node(NodeType::Class, props).map_err(graph_error)?;
        let parent = t.host.map(|h| ids[h]).unwrap_or(file_id);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        type_ids.push(id);
    }
    for (t, id) in model.derived_types.iter().zip(&type_ids) {
        if let Some(Ok(base)) = t.base {
            let props = PropertyMap::new()
                .with("resolver", "fortran_host_scope_v1")
                .with("resolved_by", "fortran_host_scope_v1")
                .with("resolution_status", "resolved_static");
            graph.add_edge(*id, type_ids[base], EdgeType::Extends, props).map_err(graph_error)?;
        }
    }
    // named generic interfaces are Interface nodes, searchable, never call targets (a call of
    // the generic name stays a `generic` site).
    for g in &model.generic_interfaces {
        let props = PropertyMap::new()
            .with("name", g.name.clone())
            .with("qualified_name", qualified_in(g.host, &g.lc))
            .with("path", path.clone())
            .with("language", "fortran")
            .with("fortran_kind", "generic")
            .with("fortran_name", g.lc.clone())
            .with("visibility", "public")
            .with("line_start", g.line_start as i64)
            .with("line_end", g.line_end as i64)
            .with("references_tracked", false);
        let id = graph.add_node(NodeType::Interface, props).map_err(graph_error)?;
        let parent = g.host.map(|h| ids[h]).unwrap_or(file_id);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    Ok(FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions: function_ids,
        classes: class_ids,
        traits: Vec::new(),
        imports: import_ids,
        parse_time: Duration::ZERO,
        line_count: ir.module.line_count,
        byte_count: 0,
    })
}

/// a type name with what it denotes: a type of this file (its line), or the lookup chain.
fn type_reference(model: &crate::model::Model, name: &str, found: &Result<usize, serde_json::Value>) -> serde_json::Value {
    match found {
        Ok(t) => json!({"name": name, "line": model.derived_types[*t].line_start}),
        Err(chain) => json!({"name": name, "steps": chain.get("steps")}),
    }
}

/// the column (from 0) of a byte of the source.
fn column(source: &str, byte: usize) -> usize {
    let byte = byte.min(source.len());
    byte - source.as_bytes()[..byte].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1)
}

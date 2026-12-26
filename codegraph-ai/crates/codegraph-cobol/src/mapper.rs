// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps the new COBOL model: programs become Class nodes, sections
//   and paragraphs Function nodes, in-file PERFORMs Calls edges, other calls unresolved sites; rewrites tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the COBOL structure to CodeGraph nodes and edges.
//!
//! programs are Class nodes, sections and paragraphs Function
//! nodes; out-of-line PERFORMs resolved inside the file become Calls edges, every other
//! PERFORM/CALL stays an explicit unresolved call site for the cross-file resolver.

use crate::extractor::CobolIR;
use crate::structure::{Caller, ProcKind, Site, SiteKind};
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use codegraph_parser_api::{with_embedding_text, CommentSyntax};

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["*", "/"], block: &[] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

/// Procedure a PERFORM names, with COBOL scope rules: `OF|IN section` qualification,
/// then the caller's section, then a unique name in the program (or copybook).
fn resolve_perform(ir: &CobolIR, site: &Site) -> Result<usize, &'static str> {
    let model = &ir.model;
    let (program, section) = match site.caller {
        Caller::Procedure(p) => {
            let procedure = &model.procedures[p];
            (procedure.program, if procedure.kind == ProcKind::Section { Some(p) } else { procedure.section })
        }
        Caller::Program(p) => (Some(p), None),
        Caller::File => (None, None),
    };
    let named: Vec<usize> = (0..model.procedures.len())
        .filter(|&i| model.procedures[i].program == program && model.procedures[i].name.eq_ignore_ascii_case(&site.target))
        .collect();
    let scoped: Vec<usize> = match &site.qualifier {
        Some(qualifier) => named
            .iter()
            .copied()
            .filter(|&i| model.procedures[i].section.is_some_and(|s| model.procedures[s].name.eq_ignore_ascii_case(qualifier)))
            .collect(),
        None => {
            let local: Vec<usize> = named.iter().copied().filter(|&i| section.is_some() && model.procedures[i].section == section).collect();
            if local.is_empty() { named } else { local }
        }
    };
    match scoped.as_slice() {
        [only] => Ok(*only),
        [] => Err("not_in_program"),
        _ => Err("ambiguous_procedure"),
    }
}

pub fn ir_to_graph(ir: &CobolIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                .with("path", ir.module.path.clone())
                .with("language", "cobol")
                .with("line_count", ir.module.line_count as i64),
        )
        .map_err(graph_error)?;

    let mut class_ids = Vec::new();
    for program in &model.programs {
        let mut props = PropertyMap::new()
            .with("name", program.name.clone())
            .with("path", path.clone())
            .with("language", "cobol")
            .with("cobol_kind", "program")
            .with("signature", format!("PROGRAM-ID. {}", program.name))
            .with("visibility", "public")
            .with("line_start", program.line_start as i64)
            .with("line_end", program.line_end as i64);
        if !program.entries.is_empty() {
            props = props.with("cobol_entries", program.entries.clone());
        }
        if program.common {
            props = props.with("cobol_common", true);
        }
        class_ids.push(graph.add_node(NodeType::Class, props).map_err(graph_error)?);
    }
    for (program, &id) in model.programs.iter().zip(&class_ids) {
        let container = program.parent.map_or(file_id, |p| class_ids[p]);
        graph.add_edge(container, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    let mut function_ids = Vec::new();
    for procedure in &model.procedures {
        let (kind, signature) = match procedure.kind {
            ProcKind::Section => ("section", format!("{} SECTION.", procedure.name)),
            ProcKind::Paragraph => ("paragraph", format!("{}.", procedure.name)),
        };
        let mut props = PropertyMap::new()
            .with("name", procedure.name.clone())
            .with("path", path.clone())
            .with("language", "cobol")
            .with("cobol_kind", kind)
            .with("signature", signature)
            .with("visibility", "public")
            .with("line_start", procedure.line_start as i64)
            .with("line_end", procedure.line_end as i64);
        if let Some(program) = procedure.program {
            props = props.with("parent_class", model.programs[program].name.clone());
        }
        let props = with_embedding_text(props, &ir.source, procedure.line_start, procedure.line_end, &COMMENTS);
        function_ids.push(graph.add_node(NodeType::Function, props).map_err(graph_error)?);
    }
    for (procedure, &id) in model.procedures.iter().zip(&function_ids) {
        let container = match (procedure.section, procedure.program) {
            (Some(section), _) => function_ids[section],
            (None, Some(program)) => class_ids[program],
            (None, None) => file_id,
        };
        graph.add_edge(container, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    // COPY → Imports of the copybook module (resolved to its file across files).
    let mut module_map: HashMap<String, NodeId> = HashMap::new();
    let mut import_ids = Vec::new();
    for copy in &model.copies {
        let key = copy.name.to_uppercase();
        let module = match module_map.get(&key) {
            Some(&id) => id,
            None => {
                let mut props = PropertyMap::new().with("name", copy.name.clone()).with("is_external", "true").with("language", "cobol");
                if let Some(library) = &copy.library {
                    props = props.with("cobol_library", library.clone());
                }
                let id = graph.add_node(NodeType::Module, props).map_err(graph_error)?;
                module_map.insert(key, id);
                id
            }
        };
        import_ids.push(module);
        graph
            .add_edge(file_id, module, EdgeType::Imports, PropertyMap::new().with("import_line", copy.line as i64))
            .map_err(graph_error)?;
    }

    // PERFORM/CALL sites.
    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    for site in &model.sites {
        let caller_id = match site.caller {
            Caller::Procedure(p) => function_ids[p],
            Caller::Program(p) => class_ids[p],
            Caller::File => file_id,
        };
        let site_id = format!("{path}:{}:{}", site.line, site.start_byte);
        let resolved = if site.kind == SiteKind::Perform { resolve_perform(ir, site) } else { Err("") };
        match resolved {
            Ok(target) => {
                let mut props = PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", "cobol_procedure_v1")
                    .with("resolved_by", "cobol_scope")
                    .with("is_direct", "true")
                    .with("call_site_kind", "perform")
                    .with("call_site_id", site_id)
                    .with("call_site_line", site.line as i64)
                    .with("call_site_start_byte", site.start_byte as i64)
                    .with("call_site_end_byte", site.end_byte as i64);
                if let Some(thru) = &site.thru {
                    props = props.with("cobol_thru", thru.clone());
                }
                graph.add_edge(caller_id, function_ids[target], EdgeType::Calls, props).map_err(graph_error)?;
            }
            Err(reason) => {
                let (kind, reason, direct) = match site.kind {
                    SiteKind::Perform => ("perform", reason, true),
                    SiteKind::Call => ("call", "external_program", true),
                    SiteKind::DynamicCall => ("dynamic_call", "dynamic", false),
                };
                let mut value = json!({"callSiteId": site_id, "callee": site.target, "rawCallee": site.target, "line": site.line,
                                      "startByte": site.start_byte, "endByte": site.end_byte, "kind": kind, "reason": reason,
                                      "isDirect": direct, "resolutionStatus": "unresolved"});
                if let Some(thru) = &site.thru {
                    value["thru"] = json!(thru);
                }
                if let Some(qualifier) = &site.qualifier {
                    value["qualifier"] = json!(qualifier);
                }
                let entry = unresolved.entry(caller_id).or_default();
                if direct && !entry.0.contains(&site.target) {
                    entry.0.push(site.target.clone());
                }
                entry.1.push(value);
            }
        }
    }
    for (caller_id, (names, sites)) in unresolved {
        let node = graph.get_node(caller_id).map_err(graph_error)?;
        let mut props = node.properties.clone().with("unresolved_call_sites", serde_json::to_string(&sites).unwrap());
        if !names.is_empty() {
            props = props.with("unresolved_calls", names);
        }
        graph.update_node_properties(caller_id, props).map_err(graph_error)?;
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

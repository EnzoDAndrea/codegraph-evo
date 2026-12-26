// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the mapper around the Elixir model: modules as Class
//   nodes, functions per name and arity, import edges, in-file Calls edges and unresolved call sites.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Elixir model to CodeGraph nodes and edges.
//!
//! modules are Class nodes, functions (per name and arity)
//! Function nodes; directives are Imports of the module named; in-file resolved sites
//! become Calls edges, the rest explicit unresolved call sites for the cross-file
//! resolver (`elixir_bindings`).

use crate::extractor::ElixirIR;
use crate::model::Target;
use codegraph::{CodeGraph, EdgeType, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use codegraph_parser_api::{with_embedding_text, CommentSyntax};

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["#", "@doc", "@spec"], block: &[("@doc \"\"\"", "\"\"\""), ("@moduledoc \"\"\"", "\"\"\"")] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &ElixirIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                .with("path", ir.module.path.clone())
                .with("language", "elixir")
                .with("line_count", ir.module.line_count as i64),
        )
        .map_err(graph_error)?;

    let mut module_ids = Vec::with_capacity(model.modules.len());
    for module in &model.modules {
        let props = PropertyMap::new()
            .with("name", module.name.clone())
            .with("qualified_name", module.name.clone())
            .with("path", path.clone())
            .with("language", "elixir")
            .with("elixir_kind", module.kind)
            .with("line_start", module.line_start as i64)
            .with("line_end", module.line_end as i64);
        let props = with_annotations(props, model, usize::MAX, module_ids.len());
        let id = graph.add_node(NodeType::Class, props).map_err(graph_error)?;
        let parent = module.parent.map_or(file_id, |p| module_ids[p]);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        module_ids.push(id);
    }

    let mut function_ids = Vec::with_capacity(model.functions.len());
    for function in &model.functions {
        let module = function.module.map(|m| model.modules[m].name.clone());
        let qualified = match &module {
            Some(module) => format!("{module}.{}/{}", function.name, function.arity),
            None => format!("{}/{}", function.name, function.arity),
        };
        let mut props = PropertyMap::new()
            .with("name", function.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", "elixir")
            .with("elixir_kind", function.kind.clone())
            .with("elixir_arity", function.arity as i64)
            .with("elixir_arity_min", function.arity_min as i64)
            .with("elixir_clauses", function.clauses as i64)
            .with("signature", function.signature.clone())
            .with("visibility", if function.is_public() { "public" } else { "private" })
            .with("line_start", function.line_start as i64)
            .with("line_end", function.line_end as i64);
        if let Some(module) = module {
            props = props.with("parent_class", module);
        }
        if let Some(complexity) = &function.complexity {
            props = props
                .with("complexity", complexity.cyclomatic_complexity as i64)
                .with("complexity_grade", complexity.grade().to_string())
                .with("complexity_branches", complexity.branches as i64)
                .with("complexity_loops", complexity.loops as i64)
                .with("complexity_logical_ops", complexity.logical_operators as i64)
                .with("complexity_nesting", complexity.max_nesting_depth as i64)
                .with("complexity_exception_handlers", complexity.exception_handlers as i64);
        }
        let props = with_embedding_text(props, &ir.source, function.line_start, function.line_end, &COMMENTS);
        let props = with_annotations(props, model, function_ids.len(), usize::MAX);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        let parent = function.module.map_or(file_id, |m| module_ids[m]);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        function_ids.push(id);
    }

    // what `use M` imports into the module that uses it
    for (index, id) in module_ids.iter().enumerate() {
        let list = |l: &[(String, usize)]| l.iter().map(|(n, a)| format!("{n}/{a}")).collect::<Vec<_>>();
        let imports: Vec<_> = model.using_imports.iter().filter(|d| d.module == Some(index))
            .map(|d| json!({"target": d.target, "only": d.only.as_ref().map(|o| list(o)), "except": list(&d.except)}))
            .collect();
        if !imports.is_empty() {
            let props = graph.get_node(*id).map_err(graph_error)?.properties.clone().with("elixir_using_imports", serde_json::to_string(&imports).unwrap());
            graph.update_node_properties(*id, props).map_err(graph_error)?;
        }
    }

    // Directives → Imports of the module named (resolved to modules across files).
    let mut modules: HashMap<String, codegraph::NodeId> = HashMap::new();
    let mut import_ids = Vec::new();
    for directive in &model.directives {
        let target = match modules.get(&directive.target) {
            Some(&id) => id,
            None => {
                let id = graph
                    .add_node(
                        NodeType::Module,
                        PropertyMap::new().with("name", directive.target.clone()).with("is_external", "true").with("language", "elixir"),
                    )
                    .map_err(graph_error)?;
                modules.insert(directive.target.clone(), id);
                id
            }
        };
        import_ids.push(target);
        let source = directive.module.map_or(file_id, |m| module_ids[m]);
        let mut props = PropertyMap::new().with("elixir_directive", directive.kind).with("import_line", directive.line as i64);
        if let Some(alias) = &directive.alias {
            props = props.with("alias", alias.clone());
        }
        if let Some(only) = &directive.only {
            props = props.with("elixir_only", only.iter().map(|(n, a)| format!("{n}/{a}")).collect::<Vec<_>>());
        }
        if !directive.except.is_empty() {
            props = props.with("elixir_except", directive.except.iter().map(|(n, a)| format!("{n}/{a}")).collect::<Vec<_>>());
        }
        if let Some(function) = directive.function {
            let f = &model.functions[function];
            props = props.with("elixir_scope_function", format!("{}/{}", f.name, f.arity));
        }
        graph.add_edge(source, target, EdgeType::Imports, props).map_err(graph_error)?;
    }

    // Call sites.
    let mut unresolved: HashMap<codegraph::NodeId, (Vec<String>, Vec<serde_json::Value>)> = HashMap::new();
    for site in &model.sites {
        let caller = match (site.caller, site.module) {
            (Some(f), _) => function_ids[f],
            (None, Some(m)) => module_ids[m],
            (None, None) => file_id,
        };
        let site_id = format!("{path}:{}:{}", site.line, site.start_byte);
        let (target_kind, written, expanded) = match &site.target {
            Target::Local => ("local", None, None),
            Target::Remote { written, expanded } => ("remote", Some(written.clone()), Some(expanded.clone())),
        };
        let callee = match &expanded {
            Some(module) => format!("{module}.{}", site.name),
            None => site.name.clone(),
        };
        match site.resolution {
            Ok(target) => {
                let mut props = PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", "elixir_module_scope_v1")
                    .with("resolved_by", "elixir_module_scope")
                    .with("is_direct", "true")
                    .with("call_site_kind", site.kind)
                    .with("call_site_target", target_kind)
                    .with("call_site_callee", callee)
                    .with("call_site_arity", site.arity as i64)
                    .with("call_site_id", site_id)
                    .with("call_site_line", site.line as i64)
                    .with("call_site_column", column(&ir.source, site.start_byte) as i64)
                    .with("call_site_start_byte", site.start_byte as i64)
                    .with("call_site_end_byte", site.end_byte as i64);
                if let Some(written) = &written {
                    props = props.with("call_site_module", written.clone());
                }
                graph.add_edge(caller, function_ids[target], EdgeType::Calls, props).map_err(graph_error)?;
            }
            Err(reason) => {
                let value = json!({"callSiteId": site_id, "callee": callee, "rawCallee": site.name, "arity": site.arity,
                                  "line": site.line, "column": column(&ir.source, site.start_byte), "startByte": site.start_byte, "endByte": site.end_byte, "kind": site.kind,
                                  "target": target_kind, "module": written, "moduleExpanded": expanded, "reason": reason,
                                  "isDirect": true, "resolutionStatus": "unresolved",
                                  "scopeFunction": site.caller.map(|f| model.functions[f].line_start)});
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

    // typespec types (`@type`/`@typep`/`@opaque`) and behaviour callbacks (`@callback`/
    // `@macrocallback`), searchable by name. Added after every in-file resolution and outside `function_ids`;
    // `elixir_bindings` skips `is_signature`, so no call targets them.
    for declaration in &model.declarations {
        let module = declaration.module.map(|m| model.modules[m].name.clone());
        let prefix = module.as_ref().map(|m| format!("{m}.")).unwrap_or_default();
        let (node_type, qualified) = if declaration.is_type() {
            (NodeType::Type, format!("{prefix}{}", declaration.name))
        } else {
            (NodeType::Function, format!("{prefix}{}/{}", declaration.name, declaration.arity))
        };
        let mut props = PropertyMap::new()
            .with("name", declaration.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", "elixir")
            .with("elixir_kind", declaration.kind)
            .with("elixir_arity", declaration.arity as i64)
            .with("elixir_arity_min", declaration.arity as i64)
            .with("signature", declaration.signature.clone())
            .with("visibility", if declaration.kind == "typep" { "private" } else { "public" })
            .with("line_start", declaration.line_start as i64)
            .with("line_end", declaration.line_end as i64)
            .with("references_tracked", false);
        if node_type == NodeType::Function {
            props = props.with("is_signature", true);
        }
        if let Some(module) = module {
            props = props.with("parent_class", module);
        }
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        let parent = declaration.module.map_or(file_id, |m| module_ids[m]);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    // `def`s inside `quote`, searchable by name, contained by the module writing the quote.
    // Outside `function_ids` and after every in-file resolution; `elixir_bindings` skips `elixir_quoted`.
    for function in &model.quoted {
        let module = function.module.map(|m| model.modules[m].name.clone());
        let qualified = match &module {
            Some(module) => format!("{module}.{}/{}", function.name, function.arity),
            None => format!("{}/{}", function.name, function.arity),
        };
        let mut props = PropertyMap::new()
            .with("name", function.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", "elixir")
            .with("elixir_kind", function.kind.clone())
            .with("elixir_arity", function.arity as i64)
            .with("elixir_arity_min", function.arity_min as i64)
            .with("elixir_clauses", function.clauses as i64)
            .with("signature", function.signature.clone())
            .with("visibility", if function.is_public() { "public" } else { "private" })
            .with("line_start", function.line_start as i64)
            .with("line_end", function.line_end as i64)
            .with("elixir_quoted", true)
            .with("references_tracked", false);
        if let Some(module) = module {
            props = props.with("parent_class", module);
        }
        let props = with_embedding_text(props, &ir.source, function.line_start, function.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        let parent = function.module.map_or(file_id, |m| module_ids[m]);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }

    Ok(FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions: function_ids,
        classes: module_ids,
        traits: Vec::new(),
        imports: import_ids,
        parse_time: Duration::ZERO,
        line_count: ir.module.line_count,
        byte_count: 0,
    })
}

/// `annotation_uses` of function `function` (index) or, with `function` out of
/// range, of module `module`: `{element, annotation, target}`, `target` = the module the attribute names.
fn with_annotations(props: PropertyMap, model: &crate::model::Model, function: usize, module: usize) -> PropertyMap {
    let uses: Vec<serde_json::Value> = model
        .annotations
        .iter()
        .filter(|a| match a.function {
            Some(f) => f == function,
            None => function >= model.functions.len() && a.module == Some(module),
        })
        .map(|a| {
            let mut u = serde_json::json!({"element": if a.function.is_some() { "function" } else { "module" }, "annotation": a.name});
            if let Some(t) = &a.target {
                u["target"] = t.clone().into();
            }
            u
        })
        .collect();
    if uses.is_empty() {
        props
    } else {
        props.with("annotation_uses", serde_json::to_string(&uses).unwrap())
    }
}

/// the column (from 0) of a byte of the source.
fn column(source: &str, byte: usize) -> usize {
    let byte = byte.min(source.len());
    byte - source.as_bytes()[..byte].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1)
}

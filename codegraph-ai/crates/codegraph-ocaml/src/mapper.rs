// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps the OCaml-specific IR to the graph using scope summaries
//   and open-module tracking, with embedding text and JSON properties.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the OCaml model to CodeGraph nodes and edges.
//!
//! the unit (or interface) and its modules are Class nodes (module
//! types Interface), simple values and `val`s Function nodes; opens and includes are
//! Imports of the module named. Every value site is an unresolved call site of its
//! caller (the innermost simple value, else the module): a local binder found before any
//! `open` makes it `local_variable` here, the rest is resolved by `ocaml_bindings` from the
//! file model (`ocaml_model`) and the scope summary of the site.

use crate::extractor::OcamlIR;
use crate::model::{Model, ScopeKind, Site};
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{with_embedding_text, CommentSyntax, FileInfo, ParserError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &[], block: &[("(*", "*)")] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

/// The scope of a site up to the structure level: the expression-level opens met from the
/// inside (None: not a module path) and what binds the name after them, if anything
/// (`local`, `local_module`). A local binder before every open settles the site.
/// The scope of a site: opens, what binds the name after them, the ancestors of an
/// object, and a local module alias with the opens outside it.
struct Summary {
    opens: Vec<Option<Vec<String>>>,
    shadow: Option<&'static str>,
    ancestors: Vec<Option<Vec<String>>>,
    alias: Option<(Vec<String>, Vec<Option<Vec<String>>>)>,
}

/// The opens outside a scope entry.
fn outer_opens(model: &Model, mut scope: Option<usize>) -> Vec<Option<Vec<String>>> {
    let mut opens = Vec::new();
    while let Some(s) = scope {
        if let ScopeKind::Open { path } = &model.scopes[s].kind {
            opens.push(path.clone());
        }
        scope = model.scopes[s].parent;
    }
    opens
}

fn scope_summary(model: &Model, site: &Site) -> Summary {
    let mut opens = Vec::new();
    let mut scope = site.scope;
    let qualified = !site.qualifier.is_empty();
    let done = |opens, shadow, ancestors| Summary { opens, shadow, ancestors, alias: None };
    while let Some(s) = scope {
        let entry = &model.scopes[s];
        match &entry.kind {
            ScopeKind::Locals { names } if !qualified && names.iter().any(|n| *n == site.name) => return done(opens, Some("local"), Vec::new()),
            ScopeKind::LocalModule { name, target: Some(target) } if qualified && *name == site.qualifier[0] => {
                return Summary { opens, shadow: Some("local_alias"), ancestors: Vec::new(), alias: Some((target.clone(), outer_opens(model, entry.parent))) };
            }
            ScopeKind::LocalModule { name, .. } if qualified && *name == site.qualifier[0] => return done(opens, Some("local_module"), Vec::new()),
            // an instance variable of the object behind local opens (a site the model could not drop): the
            // resolver checks the opens first
            ScopeKind::Instance { names, .. } if !qualified && names.iter().any(|n| *n == site.name) => return done(opens, Some("instance_variable"), Vec::new()),
            // A-OCAML-4: maybe an instance variable of an ancestor class (resolver)
            ScopeKind::Instance { ancestors, .. } if !qualified && !ancestors.is_empty() => return done(opens, Some("instance"), ancestors.clone()),
            ScopeKind::Open { path } => opens.push(path.clone()),
            _ => {}
        }
        scope = entry.parent;
    }
    done(opens, None, Vec::new())
}

pub(crate) fn ir_to_graph(ir: &OcamlIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let unit = model.modules[0].name.clone();
    let model_json = json!({
        "interface": model.interface,
        "modules": model.modules,
        "values": model.values,
        "items": model.items,
        "classes": model.classes,
    });
    let file_id = graph
        .add_node(
            NodeType::CodeFile,
            PropertyMap::new()
                .with("name", ir.module.name.clone())
                .with("path", path.clone())
                .with("language", "ocaml")
                .with("line_count", ir.module.line_count as i64)
                .with("ocaml_model", model_json.to_string()),
        )
        .map_err(graph_error)?;

    // modules
    let mut module_ids: Vec<NodeId> = Vec::with_capacity(model.modules.len());
    let mut qualified: Vec<String> = Vec::with_capacity(model.modules.len());
    let mut classes = Vec::new();
    for (index, m) in model.modules.iter().enumerate() {
        let (name, q) = match m.parent {
            None => (unit.clone(), unit.clone()),
            Some(p) => (m.name.clone(), format!("{}.{}", qualified[p], m.name)),
        };
        let mut props = PropertyMap::new()
            .with("name", name)
            .with("qualified_name", q.clone())
            .with("path", path.clone())
            .with("language", "ocaml")
            .with("ocaml_kind", m.kind)
            .with("ocaml_module", index as i64)
            .with("line_start", m.line_start as i64)
            .with("line_end", m.line_end as i64);
        if let Some(target) = &m.target {
            props = props.with("ocaml_target", target.join("."));
        }
        if !m.params.is_empty() {
            props = props.with("ocaml_params", m.params.clone());
        }
        let node_type = if m.kind == "module_type" { NodeType::Interface } else { NodeType::Class };
        let id = graph.add_node(node_type, props).map_err(graph_error)?;
        let parent = m.parent.map_or(file_id, |p| module_ids[p]);
        graph.add_edge(parent, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        module_ids.push(id);
        qualified.push(q);
        classes.push(id);
    }

    // values
    let mut value_ids: Vec<Option<NodeId>> = Vec::with_capacity(model.values.len());
    let mut functions = Vec::new();
    for (index, v) in model.values.iter().enumerate() {
        if !v.simple {
            value_ids.push(None);
            continue;
        }
        let mut props = PropertyMap::new()
            .with("name", v.name.clone())
            .with("qualified_name", format!("{}.{}", qualified[v.module], v.name))
            .with("path", path.clone())
            .with("language", "ocaml")
            .with("ocaml_kind", v.kind)
            .with("ocaml_value", index as i64)
            .with("ocaml_params", v.params as i64)
            .with("signature", v.signature.clone())
            .with("visibility", "public")
            .with("line_start", v.line_start as i64)
            .with("line_end", v.line_end as i64)
            .with("parent_class", qualified[v.module].clone());
        if let Some(complexity) = &v.complexity {
            props = props
                .with("complexity", complexity.cyclomatic_complexity as i64)
                .with("complexity_grade", complexity.grade().to_string())
                .with("complexity_branches", complexity.branches as i64)
                .with("complexity_loops", complexity.loops as i64)
                .with("complexity_logical_ops", complexity.logical_operators as i64)
                .with("complexity_nesting", complexity.max_nesting_depth as i64)
                .with("complexity_exception_handlers", complexity.exception_handlers as i64);
        }
        let props = with_embedding_text(props, &ir.source, v.line_start, v.line_end, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        graph.add_edge(module_ids[v.module], id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        value_ids.push(Some(id));
        functions.push(id);
    }

    // the methods of the classes, targets of `o#m`
    for (index, class) in model.classes.iter().enumerate() {
        for (m, method) in class.methods.iter().enumerate() {
            let owner = format!("{}.{}", qualified[class.module], class.name);
            let props = PropertyMap::new()
                .with("name", method.name.clone())
                .with("qualified_name", format!("{owner}.{}", method.name))
                .with("path", path.clone())
                .with("language", "ocaml")
                .with("ocaml_kind", "method")
                .with("ocaml_class", index as i64)
                .with("ocaml_method", m as i64)
                .with("signature", method.signature.clone())
                .with("visibility", "public")
                .with("line_start", method.line_start as i64)
                .with("line_end", method.line_end as i64)
                .with("parent_class", owner);
            let props = with_embedding_text(props, &ir.source, method.line_start, method.line_end, &COMMENTS);
            let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
            graph.add_edge(module_ids[class.module], id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
            functions.push(id);
        }
    }

    // opens and includes
    let mut import_ids = Vec::new();
    for item in &model.items {
        let (directive, target) = match &item.kind {
            crate::model::ItemKind::Open { path: Some(p) } => ("open", p),
            crate::model::ItemKind::Include { path: Some(p), .. } => ("include", p),
            _ => continue,
        };
        let target_id = graph
            .add_node(NodeType::Module, PropertyMap::new().with("name", target.join(".")).with("is_external", "true").with("language", "ocaml"))
            .map_err(graph_error)?;
        import_ids.push(target_id);
        graph
            .add_edge(module_ids[item.module], target_id, EdgeType::Imports, PropertyMap::new().with("ocaml_directive", directive))
            .map_err(graph_error)?;
    }

    // sites
    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<Value>)> = HashMap::new();
    let mut order: Vec<NodeId> = Vec::new();
    for site in &model.sites {
        let caller = site.caller.and_then(|c| value_ids[c]).unwrap_or(module_ids[site.module]);
        let Summary { opens, shadow, ancestors, alias } = scope_summary(model, site);
        let callee = if site.qualifier.is_empty() { site.name.clone() } else { format!("{}.{}", site.qualifier.join("."), site.name) };
        let reason = if site.object.is_some() {
            "ocaml_scope"
        } else if opens.is_empty() && shadow == Some("local") {
            "local_variable"
        } else if opens.is_empty() && shadow == Some("local_module") {
            "local_module"
        } else {
            "ocaml_scope"
        };
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", site.line, site.start_byte), "callee": callee, "rawCallee": site.name,
                              "kind": site.kind, "arity": site.args, "line": site.line, "column": site.col, "startByte": site.start_byte,
                              "endByte": site.end_byte, "reason": reason, "isDirect": true, "resolutionStatus": "unresolved"});
        if !site.qualifier.is_empty() {
            value["qualifier"] = json!(site.qualifier);
        }
        if let Some(object) = &site.object {
            value["ocamlObject"] = json!(object);
        }
        if reason == "ocaml_scope" {
            value["ocamlScope"] = json!({"module": site.module, "item": site.item, "opens": opens, "shadow": shadow});
            if !ancestors.is_empty() {
                value["ocamlScope"]["ancestors"] = json!(ancestors);
            }
            if let Some((target, outer)) = alias {
                value["ocamlScope"]["alias"] = json!({"target": target, "opens": outer});
            }
        }
        let entry = unresolved.entry(caller).or_insert_with(|| {
            order.push(caller);
            Default::default()
        });
        if !entry.0.contains(&callee) {
            entry.0.push(callee);
        }
        entry.1.push(value);
    }
    for caller in order {
        let (names, sites) = &unresolved[&caller];
        let node = graph.get_node(caller).map_err(graph_error)?;
        let props = node
            .properties
            .clone()
            .with("unresolved_call_sites", serde_json::to_string(sites).unwrap())
            .with("unresolved_calls", names.clone());
        graph.update_node_properties(caller, props).map_err(graph_error)?;
    }

    // type definitions, searchable by name. Added after the sites, outside `ocaml_model` and without
    // `ocaml_value`: `ocaml_bindings` resolves values only, so no call targets them.
    for t in &model.types {
        let props = PropertyMap::new()
            .with("name", t.name.clone())
            .with("qualified_name", format!("{}.{}", qualified[t.module], t.name))
            .with("path", path.clone())
            .with("language", "ocaml")
            .with("ocaml_kind", "type")
            .with("ocaml_type_kind", t.kind)
            .with("signature", t.signature.clone())
            .with("visibility", "public")
            .with("line_start", t.line_start as i64)
            .with("line_end", t.line_end as i64)
            .with("parent_class", qualified[t.module].clone())
            .with("references_tracked", false);
        let id = graph.add_node(NodeType::Type, props).map_err(graph_error)?;
        graph.add_edge(module_ids[t.module], id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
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

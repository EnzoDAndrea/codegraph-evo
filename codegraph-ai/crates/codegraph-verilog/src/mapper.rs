// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps the Verilog-specific IR to the graph with embedding text,
//   comment syntax and JSON-valued properties, and replaces the old unit tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper from the Verilog model to CodeGraph nodes and edges.
//!
//! design units (modules, interfaces, programs, packages,
//! primitives) are Class nodes, functions and tasks Function nodes owned by their unit (or by
//! the file at compilation-unit scope); `` `include `` names are imported modules. The units,
//! functions and includes of the file are kept on the CodeFile for `verilog_bindings`; every
//! instance is an unresolved site of its unit, every call one of the function or task around
//! it (else of the unit, else of the file). a file with residual syntax errors is
//! `parse_status: partial`; class header clauses are the class's
//! `verilog_supertypes` and type name uses the `verilog_type_refs` of the function,
//! unit or file around them, both read by `verilog_bindings`.

use crate::extractor::VerilogIR;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{with_embedding_text, CommentSyntax, FileInfo, ParserError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// comment syntax for the `doc` of declarations.
const COMMENTS: CommentSyntax = CommentSyntax { line: &["//"], block: &[("/*", "*/")] };

fn graph_error(e: impl std::fmt::Display) -> ParserError {
    ParserError::GraphError(e.to_string())
}

pub(crate) fn ir_to_graph(ir: &VerilogIR, graph: &mut CodeGraph, file_path: &Path) -> Result<FileInfo, ParserError> {
    let path = file_path.display().to_string();
    let model = &ir.model;
    let language = ir.module.language.clone();
    let units: Vec<Value> = model.units.iter().map(|u| json!({"kind": u.kind, "name": u.name})).collect();
    // `virtual` methods, prototypes and macros of unknown text that may declare class
    // members (read by `verilog_bindings` for calls in class methods)
    let funcs: Vec<Value> = model
        .funcs
        .iter()
        .map(|f| {
            let mut v = json!({"unit": f.unit, "kind": f.kind, "name": f.name});
            if f.is_virtual {
                v["virtual"] = true.into();
            }
            // a method of a class-body fragment (never a target)
            if f.class_item {
                v["class_item"] = true.into();
            }
            if let Some(((a, b), (c, d))) = f.region {
                v["region"] = json!([a, b, c, d]);
            }
            v
        })
        .collect();
    let protos: Vec<Value> = model.prototypes.iter().map(|p| json!({"unit": p.unit, "name": p.name, "virtual": p.is_virtual})).collect();
    let macros: Vec<Value> = model.class_macros.iter().map(|c| json!({"unit": c.unit, "header": c.header, "line": c.line})).collect();
    let includes: Vec<Value> = model.includes.iter().map(|i| json!({"name": i.name, "unit": i.unit})).collect();
    // a block import with its function, position and the end of its block
    let imports: Vec<Value> = model
        .imports
        .iter()
        .map(|i| {
            let mut v = json!({"unit": i.unit, "package": i.package, "name": i.name});
            if i.block {
                v["block"] = true.into();
                v["func"] = json!(i.func);
                if let Some((line, column)) = i.at {
                    v["line"] = line.into();
                    v["column"] = column.into();
                }
                if let Some((line, column)) = i.end {
                    v["endLine"] = line.into();
                    v["endColumn"] = column.into();
                }
            }
            v
        })
        .collect();
    let mut props = PropertyMap::new()
        .with("name", ir.module.name.clone())
        .with("path", path.clone())
        .with("language", language.clone())
        .with("line_count", ir.module.line_count as i64)
        .with("verilog_model", json!({"units": units, "funcs": funcs, "includes": includes, "imports": imports, "protos": protos, "macros": macros}).to_string());
    if !model.partial.is_empty() {
        props = props.with("parse_status", "partial").with("parse_errors", serde_json::to_string(&model.partial).unwrap());
    }
    let file_id = graph.add_node(NodeType::CodeFile, props).map_err(graph_error)?;
    let mut info = FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions: Vec::new(),
        classes: Vec::new(),
        traits: Vec::new(),
        imports: Vec::new(),
        parse_time: Duration::ZERO,
        line_count: ir.module.line_count,
        byte_count: 0,
    };

    let mut unit_ids = Vec::with_capacity(model.units.len());
    for (index, u) in model.units.iter().enumerate() {
        let mut props = PropertyMap::new()
            .with("name", u.name.clone())
            .with("qualified_name", u.name.clone())
            .with("path", path.clone())
            .with("language", language.clone())
            .with("verilog_unit", index as i64)
            .with("verilog_kind", u.kind.clone())
            .with("visibility", "public")
            .with("is_abstract", false)
            .with("line_start", u.start_line as i64)
            .with("line_end", u.end_line as i64);
        if let Some(parent) = u.parent {
            props = props.with("verilog_parent_unit", parent as i64);
        }
        let supertypes: Vec<Value> = model
            .supertypes
            .iter()
            .filter(|s| s.unit == index)
            .map(|s| json!({"relation": s.relation, "name": s.name, "scope": s.scope, "line": s.line, "column": s.col}))
            .collect();
        if !supertypes.is_empty() {
            props = props.with("verilog_supertypes", serde_json::to_string(&supertypes).unwrap());
        }
        let props = with_embedding_text(props, &ir.source, u.start_line, u.end_line, &COMMENTS);
        let id = graph.add_node(NodeType::Class, props).map_err(graph_error)?;
        graph.add_edge(file_id, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        info.classes.push(id);
        unit_ids.push(id);
    }

    let mut func_ids = Vec::with_capacity(model.funcs.len());
    for (index, f) in model.funcs.iter().enumerate() {
        let owner_name = f.unit.map(|u| model.units[u].name.clone());
        let qualified = match &owner_name {
            Some(o) => format!("{o}.{}", f.name),
            None => f.name.clone(),
        };
        let mut props = PropertyMap::new()
            .with("name", f.name.clone())
            .with("qualified_name", qualified)
            .with("path", path.clone())
            .with("language", language.clone())
            .with("verilog_func", index as i64)
            .with("verilog_kind", f.kind.clone())
            .with("signature", format!("{} {}", f.kind, f.name))
            .with("visibility", "public")
            .with("is_async", false)
            // the definition out of the class has the qualifiers of its prototype
            .with("is_static", f.is_static || f.unit.is_some() && model.prototypes.iter().any(|p| p.is_static && p.unit == f.unit && p.name == f.name))
            .with("is_abstract", false)
            .with("is_test", false)
            .with("line_start", f.start_line as i64)
            .with("line_end", f.end_line as i64)
            .with("complexity", f.complexity.cyclomatic_complexity as i64)
            .with("complexity_grade", f.complexity.grade().to_string())
            .with("complexity_branches", f.complexity.branches as i64)
            .with("complexity_loops", f.complexity.loops as i64)
            .with("complexity_logical_ops", f.complexity.logical_operators as i64)
            .with("complexity_nesting", f.complexity.max_nesting_depth as i64)
            .with("complexity_exceptions", f.complexity.exception_handlers as i64)
            .with("complexity_early_returns", f.complexity.early_returns as i64);
        if let Some(o) = owner_name {
            props = props.with("parent_class", o);
        }
        let props = with_embedding_text(props, &ir.source, f.start_line, f.end_line, &COMMENTS);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        let owner = f.unit.map(|u| unit_ids[u]).unwrap_or(file_id);
        graph.add_edge(owner, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
        func_ids.push(id);
        info.functions.push(id);
    }

    let mut modules: HashMap<String, NodeId> = HashMap::new();
    for inc in &model.includes {
        let id = match modules.get(&inc.name) {
            Some(id) => *id,
            None => {
                let id = graph
                    .add_node(NodeType::Module, PropertyMap::new().with("name", inc.name.clone()).with("is_external", "true").with("verilog_import", "include"))
                    .map_err(graph_error)?;
                modules.insert(inc.name.clone(), id);
                id
            }
        };
        graph.add_edge(file_id, id, EdgeType::Imports, PropertyMap::new()).map_err(graph_error)?;
        info.imports.push(id);
    }

    let mut unresolved: HashMap<NodeId, (Vec<String>, Vec<Value>)> = HashMap::new();
    let mut order: Vec<NodeId> = Vec::new();
    let mut add = |caller: NodeId, name: &str, value: Value| {
        let entry = unresolved.entry(caller).or_insert_with(|| {
            order.push(caller);
            Default::default()
        });
        if !entry.0.iter().any(|n| n == name) {
            entry.0.push(name.to_owned());
        }
        entry.1.push(value);
    };
    for inst in &model.instances {
        let value = json!({"callSiteId": format!("{path}:{}:{}", inst.line, inst.col), "callee": inst.module, "rawCallee": inst.module,
                           "kind": "instance", "instance": inst.name, "opaque": inst.opaque, "args": inst.port_count,
                           "line": inst.line, "column": inst.col, "reason": "verilog_scope", "isDirect": true, "resolutionStatus": "unresolved"});
        // an instance of a fragment file is a site of the file
        add(inst.unit.map(|u| unit_ids[u]).unwrap_or(file_id), &inst.module, value);
    }
    for call in &model.calls {
        let caller = call.func.map(|f| func_ids[f]).or(call.unit.map(|u| unit_ids[u])).unwrap_or(file_id);
        let mut value = json!({"callSiteId": format!("{path}:{}:{}", call.line, call.col), "callee": call.name, "rawCallee": call.name,
                           "kind": "call", "qualified": call.qualified, "scope": call.scope, "unit": call.unit, "args": call.args,
                           "line": call.line, "column": call.col, "reason": "verilog_scope", "isDirect": true, "resolutionStatus": "unresolved"});
        // in a method of a class-body fragment (a class around it, virtual dispatch). Block
        // imports are read by the resolver from the `verilog_model`, with their position.
        if call.class_item || call.func.is_some_and(|f| model.funcs[f].class_item) {
            value["classItem"] = true.into();
        }
        if let Some(r) = &call.receiver {
            value["receiver"] = json!(r);
        }
        add(caller, &call.name, value);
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
    // type name uses, by the function, unit or file around them
    let mut refs: Vec<(NodeId, Vec<Value>)> = Vec::new();
    for r in &model.type_refs {
        let owner = r.func.map(|f| func_ids[f]).or(r.unit.map(|u| unit_ids[u])).unwrap_or(file_id);
        let value = json!({"name": r.name, "scope": r.scope, "unit": r.unit, "func": r.func, "line": r.line, "column": r.col});
        match refs.iter_mut().find(|(id, _)| *id == owner) {
            Some((_, list)) => list.push(value),
            None => refs.push((owner, vec![value])),
        }
    }
    for (owner, list) in refs {
        let node = graph.get_node(owner).map_err(graph_error)?;
        let props = node.properties.clone().with("verilog_type_refs", serde_json::to_string(&list).unwrap());
        graph.update_node_properties(owner, props).map_err(graph_error)?;
    }

    // type aliases and bodyless class methods, searchable by name. They are added
    // after every site of the file is recorded, carry no `verilog_unit`/`verilog_func`/
    // `verilog_kind` and are not in the `verilog_model` the resolver reads, so no call or
    // instance can target them (`is_signature`; the definition `C::name` stays the target).
    for t in &model.typedefs {
        let mut scope: Vec<&str> = t.unit.iter().map(|&u| model.units[u].name.as_str()).collect();
        scope.extend(t.func.iter().map(|&f| model.funcs[f].name.as_str()));
        scope.push(&t.name);
        let mut props = PropertyMap::new()
            .with("name", t.name.clone())
            .with("qualified_name", scope.join("."))
            .with("path", path.clone())
            .with("language", language.clone())
            .with("verilog_decl", "typedef")
            .with("visibility", "public")
            .with("line_start", t.start_line as i64)
            .with("line_end", t.end_line as i64)
            .with("references_tracked", false);
        // its scope, for the typedef lookup (never a call target)
        if let Some(u) = t.unit {
            props = props.with("verilog_typedef_unit", u as i64);
        }
        if let Some(f) = t.func {
            props = props.with("verilog_typedef_func", f as i64);
        }
        if let Some(((a, b), (c, d))) = t.region {
            props = props.with("verilog_typedef_region", json!([a, b, c, d]).to_string());
        }
        let id = graph.add_node(NodeType::Type, props).map_err(graph_error)?;
        let owner = t.func.map(|f| func_ids[f]).or(t.unit.map(|u| unit_ids[u])).unwrap_or(file_id);
        graph.add_edge(owner, id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }
    for p in &model.prototypes {
        // a fragment's prototype has no class in its file (only in `verilog_model`)
        let Some(unit) = p.unit else { continue };
        let owner = &model.units[unit].name;
        let props = PropertyMap::new()
            .with("name", p.name.clone())
            .with("qualified_name", format!("{owner}.{}", p.name))
            .with("path", path.clone())
            .with("language", language.clone())
            .with("verilog_decl", if p.pure { format!("pure virtual {}", p.kind) } else { format!("extern {}", p.kind) })
            .with("signature", format!("{} {}", p.kind, p.name))
            .with("parent_class", owner.clone())
            .with("visibility", "public")
            .with("is_signature", true)
            .with("is_abstract", p.pure)
            .with("line_start", p.start_line as i64)
            .with("line_end", p.end_line as i64)
            .with("references_tracked", false);
        let id = graph.add_node(NodeType::Function, props).map_err(graph_error)?;
        graph.add_edge(unit_ids[unit], id, EdgeType::Contains, PropertyMap::new()).map_err(graph_error)?;
    }
    Ok(info)
}

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds ir_to_graph_with_evidence to build the graph with the
//   collected evidence.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper for converting CodeIR to CodeGraph nodes and edges

use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{CodeIR, FileInfo, ParserError};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;


pub(crate) fn ir_to_graph_with_evidence(
    ir: &CodeIR,
    graph: &mut CodeGraph,
    file_path: &Path,
    evidence: Option<&crate::evidence::Evidence>,
) -> Result<FileInfo, ParserError> {
    let mut node_map: HashMap<String, NodeId> = HashMap::new();
    let mut function_ids = Vec::new();
    let mut class_ids = Vec::new();
    let mut trait_ids = Vec::new();
    let mut import_ids = Vec::new();

    // Create module/file node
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
            .with("language", "go");

        let id = graph
            .add_node(NodeType::CodeFile, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        node_map.insert(name, id);
        id
    };

    // Add functions
    for func in &ir.functions {
        let mut props = PropertyMap::new()
            .with("name", func.name.clone())
            .with("path", file_path.display().to_string())
            .with("signature", func.signature.clone())
            .with("visibility", func.visibility.clone())
            .with("line_start", func.line_start as i64)
            .with("line_end", func.line_end as i64)
            .with("is_async", func.is_async)
            .with("is_static", func.is_static);

        if let Some(ref doc) = func.doc_comment {
            props = props.with("doc", doc.clone());
        }
        // the receiver type of a method (`func (m *T) M()`), its declaring type for search ranking
        if let Some(owner) = func.parent_class.as_ref().filter(|o| !o.is_empty()) {
            props = props.with("parent_class", owner.clone());
        }
        if let Some(ref return_type) = func.return_type {
            props = props.with("return_type", return_type.clone());
        }
        if let Some(ref body) = func.body_prefix {
            props = props.with("body_prefix", body.clone());
        }
        // Detect HTTP handler by signature pattern
        if detect_go_http_handler(&func.signature) {
            props = props
                .with("http_method", "ANY")
                .with("route", "/")
                .with("is_entry_point", true);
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

        // Link function to file
        graph
            .add_edge(file_id, func_id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // Add classes/structs
    for class in &ir.classes {
        let mut props = PropertyMap::new()
            .with("name", class.name.clone())
            .with("path", file_path.display().to_string())
            .with("visibility", class.visibility.clone())
            .with("line_start", class.line_start as i64)
            .with("line_end", class.line_end as i64)
            .with("is_abstract", class.is_abstract);

        if let Some(ref doc) = class.doc_comment {
            props = props.with("doc", doc.clone());
        }
        if let Some(ref body) = class.body_prefix {
            props = props.with("body_prefix", body.clone());
        }
        // named fields → package-local type ("" when not followed).
        if let Some(fields) = evidence.and_then(|e| e.struct_fields.get(&(class.name.clone(), class.line_start))) {
            props = props.with("go_struct_fields", serde_json::to_string(fields).unwrap_or_default());
        }
        // struct tags of the fields
        if let Some(tags) = evidence.and_then(|e| e.struct_tags.get(&(class.name.clone(), class.line_start))) {
            props = props.with("annotation_uses", serde_json::to_string(tags).unwrap_or_default());
        }
        // embedded fields in order ("" when not a package-local type)
        if let Some(embedded) = evidence.and_then(|e| e.struct_embedded.get(&(class.name.clone(), class.line_start))) {
            props = props.with("go_struct_embedded", serde_json::to_string(embedded).unwrap_or_default());
        }

        let class_id = graph
            .add_node(NodeType::Class, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        node_map.insert(class.name.clone(), class_id);
        class_ids.push(class_id);

        // Link class to file
        graph
            .add_edge(file_id, class_id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        // Add methods
        for method in &class.methods {
            let method_name = format!("{}.{}", class.name, method.name);
            let mut method_props = PropertyMap::new()
                .with("name", method_name.clone())
                .with("path", file_path.display().to_string())
                .with("signature", method.signature.clone())
                .with("visibility", method.visibility.clone())
                .with("line_start", method.line_start as i64)
                .with("line_end", method.line_end as i64)
                .with("is_method", "true")
                .with("parent_class", class.name.clone());

            if let Some(ref doc) = method.doc_comment {
                method_props = method_props.with("doc", doc.clone());
            }
            if let Some(ref body) = method.body_prefix {
                method_props = method_props.with("body_prefix", body.clone());
            }
            // Detect HTTP handler by signature pattern
            if detect_go_http_handler(&method.signature) {
                method_props = method_props
                    .with("http_method", "ANY")
                    .with("route", "/")
                    .with("is_entry_point", true);
            }

            let method_id = graph
                .add_node(NodeType::Function, method_props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;

            node_map.insert(method_name, method_id);
            function_ids.push(method_id);

            // Link method to class
            graph
                .add_edge(class_id, method_id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // Add interfaces
    for interface in &ir.traits {
        let mut props = PropertyMap::new()
            .with("name", interface.name.clone())
            .with("path", file_path.display().to_string())
            .with("visibility", interface.visibility.clone())
            .with("line_start", interface.line_start as i64)
            .with("line_end", interface.line_end as i64);

        if let Some(ref doc) = interface.doc_comment {
            props = props.with("doc", doc.clone());
        }
        // elements other than methods (embedding, type sets) and type parameters.
        if let Some((others, generic)) = evidence.and_then(|e| e.interfaces.get(&(interface.name.clone(), interface.line_start))) {
            props = props
                .with("go_interface_non_method_elements", *others as i64)
                .with("go_interface_generic", *generic);
        }
        // embedded elements in order ("" when not a package-local type name)
        if let Some(embedded) = evidence.and_then(|e| e.interface_embedded.get(&(interface.name.clone(), interface.line_start))) {
            props = props.with("go_interface_embedded", serde_json::to_string(embedded).unwrap_or_default());
        }

        let trait_id = graph
            .add_node(NodeType::Interface, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        node_map.insert(interface.name.clone(), trait_id);
        trait_ids.push(trait_id);

        // Link interface to file
        graph
            .add_edge(file_id, trait_id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // Import placeholders have a separate identity from file/function/type names.
    let mut import_modules = HashMap::new();
    // Add import nodes and relationships
    for import in &ir.imports {
        let imported_module = &import.imported;

        // Create or get import node
        let import_id = if let Some(&existing_id) = import_modules.get(imported_module) {
            existing_id
        } else {
            let props = PropertyMap::new()
                .with("name", imported_module.clone())
                .with("owner_path", file_path.display().to_string())
                .with("language", "go")
                .with("is_external", "true");

            let id = graph
                .add_node(NodeType::Module, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            import_modules.insert(imported_module.clone(), id);
            id
        };

        import_ids.push(import_id);

        // Create import edge from file to imported module
        let mut edge_props = PropertyMap::new();
        if let Some(ref alias) = import.alias {
            edge_props = edge_props.with("alias", alias.clone());
        }
        if import.is_wildcard {
            edge_props = edge_props.with("is_wildcard", "true");
        }
        if !import.symbols.is_empty() {
            edge_props = edge_props.with("symbols", import.symbols.clone());
        }
        graph
            .add_edge(file_id, import_id, EdgeType::Imports, edge_props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // Add call relationships
    // Track unresolved calls per caller for cross-file resolution
    let mut unresolved_calls: HashMap<String, Vec<String>> = HashMap::new();

    if let Some(evidence) = evidence {
        evidence.map(ir, graph, file_path, &function_ids)?;
        // the package clause keys the server's package pass.
        if let Some(package) = &evidence.package {
            let node = graph.get_node(file_id).map_err(|e| ParserError::GraphError(e.to_string()))?;
            let props = node.properties.clone().with("go_package", package.clone());
            graph
                .update_node_properties(file_id, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
        if let Some(build) = &evidence.build {
            let node = graph.get_node(file_id).map_err(|e| ParserError::GraphError(e.to_string()))?;
            let props = node.properties.clone().with("go_build", build.clone());
            graph
                .update_node_properties(file_id, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
        // what the grammar could not read is missing, and the file says so
        if let Some((row, column)) = evidence.partial {
            let node = graph.get_node(file_id).map_err(|e| ParserError::GraphError(e.to_string()))?;
            let props = node.properties.clone()
                .with("parse_status", "partial")
                .with("parse_error", format!("{}:{column}: Syntax error", row + 1));
            graph
                .update_node_properties(file_id, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }
    for call in ir.calls.iter().filter(|_| evidence.is_none()) {
        if let Some(&caller_id) = node_map.get(&call.caller) {
            if let Some(&callee_id) = node_map.get(&call.callee) {
                // Both caller and callee are in this file - create direct edge
                let edge_props = PropertyMap::new()
                    .with("call_site_line", call.call_site_line as i64)
                    .with("is_direct", call.is_direct);

                graph
                    .add_edge(caller_id, callee_id, EdgeType::Calls, edge_props)
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            } else {
                // Callee not found in this file - store for cross-file resolution
                unresolved_calls
                    .entry(call.caller.clone())
                    .or_default()
                    .push(call.callee.clone());
            }
        }
    }

    // Store unresolved calls on caller nodes for post-processing
    for (caller_name, callees) in unresolved_calls {
        if let Some(&caller_id) = node_map.get(&caller_name) {
            if let Ok(node) = graph.get_node(caller_id) {
                let mut all_callees: Vec<String> = node
                    .properties
                    .get_string_list_compat("unresolved_calls")
                    .unwrap_or_default();
                for callee in &callees {
                    if !all_callees.iter().any(|c| c == callee) {
                        all_callees.push(callee.clone());
                    }
                }
                let new_props = node
                    .properties
                    .clone()
                    .with("unresolved_calls", all_callees);
                let _ = graph.update_node_properties(caller_id, new_props);
            }
        }
    }

    // Add type reference relationships (creates References edges)
    let mut unresolved_type_refs: HashMap<NodeId, Vec<String>> = HashMap::new();

    for type_ref in &ir.type_references {
        let referrers: Vec<_> = ir
            .functions
            .iter()
            .enumerate()
            .filter(|(_, f)| f.name == type_ref.referrer && f.line_start == type_ref.line_number)
            .map(|(i, _)| function_ids[i])
            .collect();
        let referrer = if evidence.is_some() {
            (referrers.len() == 1).then(|| referrers[0])
        } else {
            node_map.get(&type_ref.referrer).copied()
        };
        if let Some(referrer_id) = referrer {
            let targets: Vec<_> = ir
                .classes
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    t.name == type_ref.type_name
                        && evidence
                            .is_none_or(|e| e.is_package_type(&t.name, t.line_start, t.line_end))
                })
                .map(|(i, _)| class_ids[i])
                .chain(
                    ir.traits
                        .iter()
                        .enumerate()
                        .filter(|(_, t)| {
                            t.name == type_ref.type_name
                                && evidence.is_none_or(|e| {
                                    e.is_package_type(&t.name, t.line_start, t.line_end)
                                })
                        })
                        .map(|(i, _)| trait_ids[i]),
                )
                .collect();
            let target = if evidence.is_some() {
                (targets.len() == 1).then(|| targets[0])
            } else {
                node_map.get(&type_ref.type_name).copied()
            };
            if let Some(type_id) = target {
                let _ = graph.add_edge(
                    referrer_id,
                    type_id,
                    EdgeType::References,
                    PropertyMap::new(),
                );
            } else {
                unresolved_type_refs
                    .entry(referrer_id)
                    .or_default()
                    .push(type_ref.type_name.clone());
            }
        }
    }

    for (referrer_id, types) in unresolved_type_refs {
        if let Ok(node) = graph.get_node(referrer_id) {
            let mut all: Vec<String> = node
                .properties
                .get_string_list_compat("unresolved_type_refs")
                .unwrap_or_default();
            for t in &types {
                if !all.iter().any(|existing| existing == t) {
                    all.push(t.clone());
                }
            }
            let new_props = node.properties.clone().with("unresolved_type_refs", all);
            let _ = graph.update_node_properties(referrer_id, new_props);
        }
    }

    // Add inheritance relationships
    for inheritance in &ir.inheritance {
        if let (Some(&child_id), Some(&parent_id)) = (
            node_map.get(&inheritance.child),
            node_map.get(&inheritance.parent),
        ) {
            let edge_props = PropertyMap::new().with("order", inheritance.order as i64);

            graph
                .add_edge(child_id, parent_id, EdgeType::Extends, edge_props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // Add implementation relationships (struct implements interface)
    for impl_rel in &ir.implementations {
        if let (Some(&implementor_id), Some(&trait_id)) = (
            node_map.get(&impl_rel.implementor),
            node_map.get(&impl_rel.trait_name),
        ) {
            graph
                .add_edge(
                    implementor_id,
                    trait_id,
                    EdgeType::Implements,
                    PropertyMap::new(),
                )
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // defined types and aliases (Type) and interface methods (bodyless Function, `is_signature`),
    // searchable by name. Added after every in-file resolution and never in `node_map` or `function_ids` (the
    // call evidence indexes): no call, reference, import or implementation targets them.
    let declarations = ir
        .module
        .iter()
        .flat_map(|m| m.attributes.iter())
        .filter_map(|a| a.strip_prefix(crate::visitor::DECLARATION_ATTRIBUTE))
        .filter_map(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
    for declaration in declarations {
        let text = |key: &str| declaration[key].as_str().unwrap_or("").to_owned();
        let (name, owner) = (text("name"), text("owner"));
        let method = declaration["kind"] == "interface_method";
        let qualified = if owner.is_empty() { name.clone() } else { format!("{owner}.{name}") };
        let mut props = PropertyMap::new()
            .with("name", name)
            .with("qualified_name", qualified)
            .with("path", file_path.display().to_string())
            .with("language", "go")
            .with("signature", text("signature"))
            .with("visibility", text("visibility"))
            .with("line_start", declaration["lineStart"].as_i64().unwrap_or(0))
            .with("line_end", declaration["lineEnd"].as_i64().unwrap_or(0))
            .with("go_declaration_kind", text("kind"))
            .with("references_tracked", false);
        let owner_line = declaration["ownerLine"].as_u64().map(|l| l as usize);
        // the normalised signature of an interface method.
        if let (true, Some(line), Some(signature)) = (method, owner_line, evidence) {
            let key = (owner.clone(), line, text("name"), declaration["lineStart"].as_u64().unwrap_or(0) as usize);
            if let Some(signature) = signature.interface_methods.get(&key) {
                props = props.with("go_method_signature", signature.clone());
            }
        }
        if method {
            props = props
                .with("is_signature", true)
                .with("is_abstract", true)
                .with("is_method", "true")
                .with("parent_class", owner.clone());
        }
        let node_type = if method { NodeType::Function } else { NodeType::Type };
        let id = graph
            .add_node(node_type, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        let container = ir
            .traits
            .iter()
            .position(|t| !owner.is_empty() && t.name == owner && Some(t.line_start) == owner_line)
            .map(|i| trait_ids[i])
            .unwrap_or(file_id);
        graph
            .add_edge(container, id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // Count source lines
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

/// Detect Go HTTP handler functions by signature pattern.
///
/// Recognizes:
/// - Standard library: `func(w http.ResponseWriter, r *http.Request)`
/// - Gin: `func(c *gin.Context)`
/// - Echo: `func(c echo.Context)`
/// - Fiber: `func(c *fiber.Ctx)`
fn detect_go_http_handler(signature: &str) -> bool {
    let lower = signature.to_lowercase();
    (lower.contains("responsewriter") && lower.contains("request"))
        || (lower.contains("http.responsewriter") && lower.contains("http.request"))
        || lower.contains("gin.context")
        || lower.contains("echo.context")
        || lower.contains("fiber.ctx")
}

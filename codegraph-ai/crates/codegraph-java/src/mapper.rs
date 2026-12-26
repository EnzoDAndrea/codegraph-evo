// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds ir_to_graph_with_call_owners and
//   ir_to_graph_with_evidence, which use the collected evidence when building the graph.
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
    call_owners: Option<&[usize]>,
    evidence: Option<&crate::evidence::Evidence>,
) -> Result<FileInfo, ParserError> {
    if let Some(owners) = call_owners {
        if owners.len() != ir.calls.len() || owners.iter().any(|&owner| owner >= ir.functions.len()) {
            return Err(ParserError::GraphError("Invalid Java call ownership".to_string()));
        }
    }
    let mut node_map: HashMap<String, NodeId> = HashMap::new();
    let mut function_ids = Vec::new();
    let mut class_ids = Vec::new();
    let mut trait_ids = Vec::new();
    let mut import_ids = Vec::new();
    // supertypes resolve only to type nodes, or to an import placeholder of the same name.
    let mut type_map: HashMap<String, NodeId> = HashMap::new();
    let mut import_placeholders: HashMap<String, NodeId> = HashMap::new();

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
        // the package, for the repository-wide hierarchy check
        if let Some(package) = evidence.and_then(|e| e.package.clone()) {
            props = props.with("java_package", package);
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
            .with("language", "java");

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
            .with("is_static", func.is_static)
            .with("is_abstract", func.is_abstract)
            .with("is_test", func.is_test);

        if let Some(ref doc) = func.doc_comment {
            props = props.with("doc", doc.clone());
        }
        if let Some(ref return_type) = func.return_type {
            props = props.with("return_type", return_type.clone());
        }
        if let Some(ref parent) = func.parent_class {
            props = props.with("parent_class", parent.clone());
        }
        if !func.parameters.is_empty() {
            let param_names: Vec<String> = func.parameters.iter().map(|p| p.name.clone()).collect();
            props = props.with("parameters", param_names);
        }
        if !func.attributes.is_empty() {
            props = props.with("annotations", func.attributes.clone());
        }
        // Detect HTTP handler annotations (Spring MVC, JAX-RS)
        if let Some((method, route)) = detect_java_http_annotation(&func.attributes) {
            props = props
                .with("http_method", method)
                .with("route", route)
                .with("is_entry_point", true);
        }
        if let Some(ref body) = func.body_prefix {
            props = props.with("body_prefix", body.clone());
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

        // Class nodes are created below; defer method containment until then.
        if func.parent_class.is_none() {
            graph
                .add_edge(file_id, func_id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // Add classes
    for (class_index, class) in ir.classes.iter().enumerate() {
        let mut props = PropertyMap::new()
            .with("name", class.name.clone())
            .with("path", file_path.display().to_string())
            .with("visibility", class.visibility.clone())
            .with("line_start", class.line_start as i64)
            .with("line_end", class.line_end as i64)
            .with("is_abstract", class.is_abstract);

        if let Some(evidence) = evidence {
            if let Some(&(start, end)) = evidence.class_ranges.get(class_index) {
                props = props.with("declaration_start_byte", start as i64)
                    .with("declaration_end_byte", end as i64);
                // the header, for the repository-wide hierarchy check
                if let Some((supers, nested)) = evidence.header((start, end)) {
                    props = props.with("java_supertypes", supers).with("java_nested", nested).with("java_type_start", start as i64);
                    // the fields the type declares (a field may obscure a type name)
                    if let Some(fields) = evidence.fields((start, end)).filter(|f| !f.is_empty()) {
                        props = props.with("java_fields", fields.to_vec());
                    }
                    if let Some((_, written, parameters)) = evidence.generic_headers.iter().find(|(r, _, _)| *r == (start, end)) {
                        if written.iter().any(|w| w.contains('<')) {
                            props = props.with("java_supertypes_written", written.clone());
                        }
                        if !parameters.is_empty() {
                            props = props.with("java_type_parameters", parameters.clone());
                        }
                    }
                }
            }
            if let Some((_, kind)) = evidence.synthetic_classes.iter().find(|(index, _)| *index == class_index) {
                props = props.with("is_synthetic", true).with("source_scope_kind", *kind);
            }
        }

        if let Some(ref doc) = class.doc_comment {
            props = props.with("doc", doc.clone());
        }
        if !class.attributes.is_empty() {
            props = props.with("attributes", class.attributes.clone());
        }
        if !class.type_parameters.is_empty() {
            props = props.with("type_parameters", class.type_parameters.clone());
        }
        if let Some(ref body) = class.body_prefix {
            props = props.with("body_prefix", body.clone());
        }

        let class_id = graph
            .add_node(NodeType::Class, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        node_map.insert(class.name.clone(), class_id);
        type_map.insert(class.name.clone(), class_id);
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
            if !method.attributes.is_empty() {
                method_props = method_props.with("annotations", method.attributes.clone());
            }
            // Detect HTTP handler annotations (Spring MVC, JAX-RS)
            if let Some((http_method, route)) =
                detect_java_http_annotation(&method.attributes)
            {
                method_props = method_props
                    .with("http_method", http_method)
                    .with("route", route)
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

    // ownership is declaration-local, never last-name-wins.
    for (function_index, (func, &func_id)) in ir.functions.iter().zip(&function_ids).enumerate() {
        let Some(parent) = &func.parent_class else { continue };
        if let Some(evidence) = evidence {
            if let Some(owner) = evidence.functions[function_index].owner {
                if let Some(class_index) = evidence.class_ranges.iter().position(|&range| range == owner) {
                    graph.add_edge(class_ids[class_index], func_id, EdgeType::Contains, PropertyMap::new())
                        .map_err(|e| ParserError::GraphError(e.to_string()))?;
                }
            }
            continue;
        }
        let mut candidates: Vec<_> = ir.classes.iter().zip(&class_ids)
            .filter(|(class, _)| &class.name == parent
                && class.line_start <= func.line_start && class.line_end >= func.line_end)
            .collect();
        candidates.sort_by_key(|(class, _)| class.line_end - class.line_start);
        if let Some((class, &class_id)) = candidates.first() {
            let size = class.line_end - class.line_start;
            if candidates.get(1).is_some_and(|(other, _)| other.line_end - other.line_start == size) {
                continue;
            }
            graph.add_edge(class_id, func_id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // Add interfaces
    for trait_entity in &ir.traits {
        let mut props = PropertyMap::new()
            .with("name", trait_entity.name.clone())
            .with("path", file_path.display().to_string())
            .with("visibility", trait_entity.visibility.clone())
            .with("line_start", trait_entity.line_start as i64)
            .with("line_end", trait_entity.line_end as i64);

        if let Some(ref doc) = trait_entity.doc_comment {
            props = props.with("doc", doc.clone());
        }
        if !trait_entity.attributes.is_empty() {
            props = props.with("attributes", trait_entity.attributes.clone());
        }
        if !trait_entity.required_methods.is_empty() {
            let method_names: Vec<String> = trait_entity
                .required_methods
                .iter()
                .map(|m| m.name.clone())
                .collect();
            props = props.with("required_methods", method_names);
        }
        // the header, for the repository-wide hierarchy check
        if let Some(evidence) = evidence {
            let index = trait_ids.len();
            if let Some(&range) = evidence.interface_ranges.get(index) {
                if let Some((supers, nested)) = evidence.header(range) {
                    props = props.with("java_supertypes", supers).with("java_nested", nested).with("java_type_start", range.0 as i64)
                        // the range of the declaration, as for classes
                        .with("declaration_start_byte", range.0 as i64).with("declaration_end_byte", range.1 as i64);
                    if let Some(fields) = evidence.fields(range).filter(|f| !f.is_empty()) {
                        props = props.with("java_fields", fields.to_vec());
                    }
                    if let Some((_, written, parameters)) = evidence.generic_headers.iter().find(|(r, _, _)| *r == range) {
                        if written.iter().any(|w| w.contains('<')) {
                            props = props.with("java_supertypes_written", written.clone());
                        }
                        if !parameters.is_empty() {
                            props = props.with("java_type_parameters", parameters.clone());
                        }
                    }
                }
            }
        }

        let trait_id = graph
            .add_node(NodeType::Interface, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        node_map.insert(trait_entity.name.clone(), trait_id);
        type_map.insert(trait_entity.name.clone(), trait_id);
        trait_ids.push(trait_id);

        // Link interface to file
        graph
            .add_edge(file_id, trait_id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    if let Some(evidence) = evidence {
        for (index, declaration) in evidence.functions.iter().enumerate() {
            if let Some(owner) = declaration.owner {
                if let Some(interface_index) = evidence.interface_ranges.iter().position(|&range| range == owner) {
                    graph.add_edge(trait_ids[interface_index], function_ids[index], EdgeType::Contains, PropertyMap::new())
                        .map_err(|e| ParserError::GraphError(e.to_string()))?;
                }
            }
        }
    }

    // Add import nodes and relationships
    for import in &ir.imports {
        let imported_module = &import.imported;

        // Create or get import node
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
        if !import.is_wildcard
            && graph.get_node(import_id).is_ok_and(|node| node.node_type == NodeType::Module)
        {
            import_placeholders.insert(imported_module.clone(), import_id);
        }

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
    let mut unresolved_calls: HashMap<NodeId, Vec<String>> = HashMap::new();

    if let Some(evidence) = evidence {
        crate::evidence::map_calls(ir, evidence, graph, file_path, &function_ids)?;
        // `annotation_uses` = [{element, annotation}] on the owning type or method node
        let mut owners: HashMap<(usize, usize), NodeId> = HashMap::new();
        for (index, declaration) in evidence.functions.iter().enumerate() {
            if let Some(&id) = function_ids.get(index) {
                owners.insert((declaration.start, declaration.end), id);
            }
        }
        for (range, id) in evidence.class_ranges.iter().zip(&class_ids) {
            owners.insert(*range, *id);
        }
        for (range, id) in evidence.interface_ranges.iter().zip(&trait_ids) {
            owners.insert(*range, *id);
        }
        let mut uses: HashMap<NodeId, Vec<serde_json::Value>> = HashMap::new();
        for (range, element, annotation) in &evidence.annotations {
            if let Some(&id) = owners.get(range) {
                uses.entry(id).or_default().push(serde_json::json!({"element": element, "annotation": annotation}));
            }
        }
        for (id, list) in uses {
            let node = graph.get_node(id).map_err(|e| ParserError::GraphError(e.to_string()))?;
            let text = serde_json::to_string(&list).map_err(|e| ParserError::GraphError(e.to_string()))?;
            let props = node.properties.clone().with("annotation_uses", text);
            graph.update_node_properties(id, props).map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }
    for (call_index, call) in ir.calls.iter().enumerate().filter(|_| evidence.is_none()) {
        let caller_id = match call_owners {
            Some(owners) => owners.get(call_index).and_then(|&owner| function_ids.get(owner)).copied(),
            None => node_map.get(&call.caller).copied(),
        };
        if let Some(caller_id) = caller_id {
            if let Some(&callee_id) = node_map.get(&call.callee) {
                let edge_props = PropertyMap::new()
                    .with("call_site_line", call.call_site_line as i64)
                    .with("is_direct", call.is_direct);

                graph
                    .add_edge(caller_id, callee_id, EdgeType::Calls, edge_props)
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            } else {
                unresolved_calls
                    .entry(caller_id)
                    .or_default()
                    .push(call.callee.clone());
            }
        }
    }

    // Store unresolved calls on caller nodes for post-processing
    for (caller_id, callees) in unresolved_calls {
        let node = graph.get_node(caller_id)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        let mut all_callees: Vec<String> = node.properties
            .get_string_list_compat("unresolved_calls").unwrap_or_default();
        for callee in &callees {
            if !all_callees.iter().any(|c| c == callee) {
                all_callees.push(callee.clone());
            }
        }
        let new_props = node.properties.clone().with("unresolved_calls", all_callees);
        graph.update_node_properties(caller_id, new_props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // an Extends/Implements edge targets the Class/Interface node declaring the
    // supertype by Java scoping in this file (never a constructor or the CodeFile). An unresolved
    // supertype keeps at most its import placeholder of exactly the written name.
    let type_node = |range: (usize, usize)| -> Option<NodeId> {
        let evidence = evidence?;
        if let Some(index) = evidence.class_ranges.iter().position(|&r| r == range) {
            return class_ids.get(index).copied();
        }
        let index = evidence.interface_ranges.iter().position(|&r| r == range)?;
        trait_ids.get(index).copied()
    };
    let supertype_edge = |child: Option<(usize, usize)>, child_name: &str, parent: &str| -> Option<(NodeId, NodeId)> {
        let (child_id, parent_id) = match (evidence, child) {
            (Some(evidence), Some(child)) => {
                let child_id = type_node(child)?;
                let target = evidence.resolve_supertype(child, parent)
                    .and_then(|index| type_node(evidence.types[index].range));
                (child_id, target)
            }
            (Some(_), None) => return None,
            (None, _) => (*type_map.get(child_name)?, type_map.get(parent).copied()),
        };
        Some((child_id, parent_id.or_else(|| import_placeholders.get(parent).copied())?))
    };
    let children = |relations: &[(usize, usize)], index: usize| evidence.and_then(|_| relations.get(index).copied());
    let no_children = Vec::new();
    let inheritance_children = evidence.map_or(&no_children, |e| &e.inheritance_children);
    let implementation_children = evidence.map_or(&no_children, |e| &e.implementation_children);

    // Add inheritance relationships
    for (index, inheritance) in ir.inheritance.iter().enumerate() {
        if let Some((child_id, parent_id)) =
            supertype_edge(children(inheritance_children, index), &inheritance.child, &inheritance.parent)
        {
            let edge_props = PropertyMap::new().with("order", inheritance.order as i64);

            graph
                .add_edge(child_id, parent_id, EdgeType::Extends, edge_props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // Add implementation relationships (class implements interface)
    for (index, impl_rel) in ir.implementations.iter().enumerate() {
        if let Some((implementor_id, trait_id)) =
            supertype_edge(children(implementation_children, index), &impl_rel.implementor, &impl_rel.trait_name)
        {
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

/// Detect Java HTTP handler annotations (Spring MVC, JAX-RS).
///
/// Recognizes:
/// - Spring: `@GetMapping("/path")`, `@PostMapping`, `@RequestMapping`
/// - JAX-RS: `@GET`, `@POST`, `@PUT`, `@DELETE`, `@Path("/path")`
fn detect_java_http_annotation(annotations: &[String]) -> Option<(String, String)> {
    for ann in annotations {
        let lower = ann.to_lowercase();
        // Spring MVC: @GetMapping("/path"), @PostMapping, etc.
        for method in &["get", "post", "put", "delete", "patch"] {
            let pattern = format!("{}mapping", method);
            if lower.contains(&pattern) {
                let route = extract_annotation_value(ann).unwrap_or_else(|| "/".to_string());
                return Some((method.to_uppercase(), route));
            }
        }
        // @RequestMapping(method = RequestMethod.GET, value = "/path")
        if lower.contains("requestmapping") {
            let method = if lower.contains("post") {
                "POST"
            } else if lower.contains("put") {
                "PUT"
            } else if lower.contains("delete") {
                "DELETE"
            } else if lower.contains("patch") {
                "PATCH"
            } else {
                "GET"
            };
            let route = extract_annotation_value(ann).unwrap_or_else(|| "/".to_string());
            return Some((method.to_string(), route));
        }
        // JAX-RS: @GET, @POST, @PUT, @DELETE
        let trimmed = ann.trim().trim_start_matches('@');
        match trimmed.to_uppercase().as_str() {
            "GET" => return Some(("GET".to_string(), "/".to_string())),
            "POST" => return Some(("POST".to_string(), "/".to_string())),
            "PUT" => return Some(("PUT".to_string(), "/".to_string())),
            "DELETE" => return Some(("DELETE".to_string(), "/".to_string())),
            _ => {}
        }
    }
    None
}

/// Extract the first quoted string value from an annotation.
///
/// Handles patterns like `@GetMapping("/users")` or `@RequestMapping(value="/users")`.
fn extract_annotation_value(ann: &str) -> Option<String> {
    let bytes = ann.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i + 1;
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            if i < bytes.len() {
                return Some(String::from_utf8_lossy(&bytes[start..i]).to_string());
            }
        }
        i += 1;
    }
    None
}

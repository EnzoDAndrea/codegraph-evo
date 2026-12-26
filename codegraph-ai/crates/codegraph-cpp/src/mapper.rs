// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Resolves base classes by C++ scope lookup, with template
//   arguments and per-branch preprocessor conditions, and maps extraction evidence into the graph.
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

        if let Some(ast) = evidence {
            props = props.with(
                "parse_status",
                if ast.syntax_partial {
                    "partial"
                } else {
                    "complete"
                },
            );
        }
        if let Some(ref doc) = module.doc_comment {
            props = props.with("doc", doc.clone());
        }
        // the macros the file defines, by kind, for the server's check
        if let Some(ast) = evidence {
            let definitions = &ast.macro_definitions;
            for (key, names) in [
                ("cpp_parameter_macros", &definitions.parameter),
                ("cpp_specifier_macros", &definitions.specifier),
                ("cpp_other_macros", &definitions.other),
            ] {
                if !names.is_empty() {
                    props = props.with(key, names.iter().cloned().collect::<Vec<String>>());
                }
            }
            // the file- and namespace-scope usings, `namespace|name|line`
            // (the line gives the server the macro namespaces in force)
            let mut usings: Vec<String> =
                ast.exported_usings.iter().map(|(namespace, name, line)| format!("{namespace}|{name}|{line}")).collect();
            usings.sort();
            usings.dedup();
            if !usings.is_empty() {
                props = props.with("cpp_exported_usings", usings);
            }
            // the namespace-scope using-directives, `namespace|nominated|line`
            let directives: Vec<String> =
                ast.using_directives.iter().map(|(namespace, nominated, line)| format!("{namespace}|{nominated}|{line}")).collect();
            if !directives.is_empty() {
                props = props.with("cpp_using_directives", directives);
            }
            // the namespace-scope using-declarations, `namespace|declared|line`
            let declarations: Vec<String> =
                ast.using_declarations.iter().map(|(namespace, written, line)| format!("{namespace}|{written}|{line}")).collect();
            if !declarations.is_empty() {
                props = props.with("cpp_using_declarations", declarations);
            }
            // the namespace-scope variables, `namespace|name|type`
            let variables: Vec<String> =
                ast.namespace_variables.iter().map(|(namespace, name, written)| format!("{namespace}|{name}|{written}")).collect();
            if !variables.is_empty() {
                props = props.with("cpp_namespace_variables", variables);
            }
            // the file- and namespace-scope namespace aliases, `namespace|alias|target|line`
            let aliases: Vec<String> = ast
                .namespace_aliases
                .iter()
                .map(|(namespace, alias, target, line)| format!("{namespace}|{alias}|{target}|{line}"))
                .collect();
            if !aliases.is_empty() {
                props = props.with("cpp_namespace_aliases", aliases);
            }
            // the names declared at namespace scope (`a::b::name`), for the server's check that a
            // nominated namespace does not declare a called name
            let mut declared: Vec<String> = ast.declarations.iter().cloned().collect();
            declared.sort();
            if !declared.is_empty() {
                props = props.with("cpp_namespace_names", declared);
            }
            // the namespaces the file opens (the `ID3v2` of `ID3v2::Tag::size() {…}` is none of them)
            if !ast.namespaces.is_empty() {
                let mut opened: Vec<String> = ast.namespaces.iter().cloned().collect();
                opened.sort();
                props = props.with("cpp_namespaces", opened);
            }
            if !ast.inline_namespaces.is_empty() {
                props = props.with("cpp_inline_namespaces", ast.inline_namespaces.clone());
            }
            if !ast.forward_templates.is_empty() {
                props = props.with("cpp_forward_templates", ast.forward_templates.clone());
            }
            if !ast.typed_suites.is_empty() {
                props = props.with("cpp_typed_suites", ast.typed_suites.clone());
            }
            if !ast.deduction_guides.is_empty() {
                props = props.with("cpp_deduction_guides", ast.deduction_guides.clone());
            }
            // where the file may use a macro that writes declarations
            if !ast.macro_uses.is_empty() {
                props = props.with("cpp_macro_uses", serde_json::to_string(&ast.macro_uses).unwrap_or_default());
            }
            // `NAME|line|depth|branch` of the identifiers alone on their line, for
            // the server's macro namespaces
            if !ast.macro_sites.is_empty() {
                props = props.with(
                    "cpp_macro_sites",
                    ast.macro_sites.iter().map(|site| site.entry()).collect::<Vec<String>>(),
                );
            }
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
            .with("language", "cpp");

        let id = graph
            .add_node(NodeType::CodeFile, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        node_map.insert(name, id);
        id
    };

    // Add functions
    for (function_index, func) in ir.functions.iter().enumerate() {
        let mut props = PropertyMap::new()
            .with("name", func.name.clone())
            .with(
                "qualified_name",
                func.parent_class
                    .as_ref()
                    .filter(|p| !func.name.starts_with(&format!("{p}::")))
                    .map(|p| format!("{p}::{}", func.name))
                    .unwrap_or_else(|| func.name.clone()),
            )
            .with("language", "cpp")
            .with("path", file_path.display().to_string())
            .with("signature", func.signature.clone())
            .with("visibility", func.visibility.clone())
            .with("line_start", func.line_start as i64)
            .with("line_end", func.line_end as i64)
            .with("is_async", func.is_async)
            .with("is_static", func.is_static)
            .with("is_abstract", func.is_abstract)
            .with("is_test", func.is_test);

        if let Some(ast) = evidence.and_then(|e| e.functions.get(function_index)) {
            // the normalized parameter list and overload qualifiers of the declarator
            if let Some(ref parameters) = ast.parameter_signature {
                props = props.with("cpp_parameter_signature", parameters.clone());
            }
            // the template header and parameters, template parameters by position
            if let Some(ref template) = ast.template_signature {
                props = props.with("cpp_template_signature", template.clone());
                if !ast.template_parameters.is_empty() {
                    props = props.with("cpp_template_parameters", ast.template_parameters.clone());
                }
                if let Some(ref names) = ast.template_types {
                    props = props.with("cpp_template_types", names.clone());
                }
            }
            if ast.test_body {
                props = props.with("cpp_test_body", true);
            }
            if !ast.member_constraints.is_empty() {
                props = props.with("cpp_member_constraints", ast.member_constraints.clone());
            }
            if let Some(calls) = &ast.parameter_calls {
                props = props.with("cpp_parameter_calls", calls.clone());
            }
            if let Some(position) = ast.returns_call_of {
                props = props.with("cpp_returns_call_of", position as i64);
            }
            if let Some(ref returns) = ast.return_exprs {
                props = props.with("cpp_return_exprs", returns.clone());
            }
            // a definition by `= default` / `= delete`
            if let Some(special) = ast.special_definition {
                props = props.with("cpp_special_definition", special);
            }
            // the parameters with a default argument (arity of a member call)
            if ast.default_arguments > 0 {
                props = props.with("cpp_default_arguments", ast.default_arguments as i64);
            }
            // a free function of internal linkage is never bound from another file
            if func.parent_class.is_none() && (ast.anonymous_namespace || func.is_static) {
                props = props.with("cpp_internal_linkage", true);
            }
            // the conditions the definition exists under
            if !ast.branches.is_empty() {
                props = props.with("cpp_branches", serde_json::json!(ast.branches).to_string());
            }
            props = props
                .with("declaration_start_byte", ast.start_byte as i64)
                .with("declaration_end_byte", ast.end_byte as i64)
                .with("source_scope_kind", ast.source_kind.clone());
            if ast.partial || ast.definition_reason == Some("macro_modifier") {
                props = props.with("parse_status", "partial");
            }
            if matches!(
                ast.source_kind.as_str(),
                "field_initializer" | "field_recovery" | "enum_initializer" | "conditional_body"
            ) {
                props = props.with("is_synthetic", true);
            }
        }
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
            props = props.with("attributes", func.attributes.clone());
        }
        if func.is_test {
            if let Some(terms) = func.attributes.iter().find_map(|s| s.strip_prefix("test_terms:")) {
                props = props.with("test_terms", terms.to_owned());
            }
        }
        if let Some(ref body) = func.body_prefix {
            props = props.with("body_prefix", body.clone());
        }

        // Add complexity metrics if available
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

        // Class nodes are created below. Link method owners after all entities exist.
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

        if let Some(&(start, end)) = evidence.and_then(|e| e.classes.get(class_index)) {
            props = props
                .with("declaration_start_byte", start as i64)
                .with("declaration_end_byte", end as i64);
        }
        if class.attributes.iter().any(|a| a == "anonymous") {
            props = props.with("is_synthetic", true);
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
        // the class scope seen from its out-of-class member definitions; macro forms
        // blanked in the body may declare any name
        if let Some((lookup, &(start, end))) = evidence.and_then(|e| {
            e.class_lookups.get(class_index).and_then(Option::as_ref).zip(e.classes.get(class_index))
        }) {
            let blanked = evidence.is_some_and(|e| e.class_macros.iter().any(|m| start <= m.start && m.start < end));
            let unproven = lookup.unproven.or(blanked.then_some("class_macro"));
            // the blanked names of the class body by kind, for the server's check of a
            // `class_macro` class (rule, member passes)
            if blanked {
                for (key, kind) in [
                    ("class_parameter_macros", crate::macro_scope::MacroKind::Parameter),
                    ("class_specifier_macros", crate::macro_scope::MacroKind::Specifier),
                ] {
                    let names: std::collections::BTreeSet<String> = evidence
                        .map(|e| e.class_macros.iter().filter(|m| m.kind == kind && start <= m.start && m.start < end).map(|m| m.name.clone()).collect())
                        .unwrap_or_default();
                    if !names.is_empty() {
                        props = props.with(key, names.into_iter().collect::<Vec<_>>());
                    }
                }
            }
            props = props
                .with("cpp_member_names", {
                    // `tr`, declared by `Q_OBJECT` / `Q_GADGET`
                    let mut names = lookup.members.clone();
                    if evidence.is_some_and(|e| e.qt_meta.get(class_index).copied().flatten().is_some()) && !names.iter().any(|n| n == "tr") {
                        names.push("tr".to_owned());
                        names.sort();
                    }
                    names
                })
                .with("cpp_member_lookup", unproven.unwrap_or("proven"))
                .with("cpp_base_count", lookup.bases as i64);
            if let Some(names) = &lookup.template_types {
                props = props.with("cpp_template_types", names.clone());
            }
            if let Some(names) = lookup.template_names.as_ref().filter(|n| !n.is_empty()) {
                props = props.with("cpp_template_names", names.clone());
            }
            if !lookup.usings.is_empty() {
                props = props.with("cpp_member_usings", lookup.usings.clone());
            }
            if !lookup.conditions.is_empty() {
                props = props.with("cpp_conditions", lookup.conditions.clone());
            }
            if !lookup.using_paths.is_empty() {
                props = props.with("cpp_using_paths", lookup.using_paths.clone());
            }
            if !lookup.parameters.is_empty() {
                props = props.with("cpp_template_parameters", lookup.parameters.clone());
            }
            if !lookup.asks.is_empty() {
                props = props.with("cpp_class_requires", lookup.asks.clone());
            }
            if !lookup.written_bases.is_empty() {
                props = props.with("cpp_written_bases", lookup.written_bases.clone());
            }
            if !lookup.members_known {
                props = props.with("cpp_members_unknown", true);
            }
            // the class-typed data members (`name|ptr|D`, `name|val|D`)
            if !lookup.fields.is_empty() {
                props = props.with("cpp_field_types", lookup.fields.clone())
                    .with("cpp_field_cv", lookup.field_cv.clone());
            }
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

        // moc's `static QString tr(const char *, const char * = nullptr, int = -1)`, declared by
        // the class's `Q_OBJECT` / `Q_GADGET` at the macro's line
        if let Some(line) = evidence.and_then(|e| e.qt_meta.get(class_index).copied().flatten()) {
            let parameters = "(const char *sourceText, const char *disambiguation = nullptr, int n = -1)";
            let tr_props = PropertyMap::new()
                .with("name", "tr")
                .with("qualified_name", format!("{}::tr", class.name))
                .with("path", file_path.display().to_string())
                .with("language", "cpp")
                .with("signature", format!("static QString tr{parameters}"))
                .with("cpp_parameter_signature", parameters)
                .with("cpp_default_arguments", 2i64)
                .with("visibility", "public")
                .with("line_start", line as i64)
                .with("line_end", line as i64)
                .with("is_method", "true")
                .with("cpp_qt_meta", true)
                .with("parent_class", class.name.clone());
            let tr_id = graph
                .add_node(NodeType::Function, tr_props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            graph
                .add_edge(class_id, tr_id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }

        // Add methods
        for method in &class.methods {
            let method_name = format!("{}::{}", class.name, method.name);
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

    // exact source-backed containment, independent of name-map order.
    for (index, func) in ir.functions.iter().enumerate() {
        let Some(parent) = &func.parent_class else {
            continue;
        };
        let ast = evidence.and_then(|e| e.functions.get(index));
        let mut candidates: Vec<_> = ir
            .classes
            .iter()
            .enumerate()
            .filter(|(class_index, class)| {
                if &class.name != parent {
                    return false;
                }
                match (ast, evidence.and_then(|e| e.classes.get(*class_index))) {
                    (Some(f), Some(&(start, end))) => start <= f.start_byte && f.end_byte <= end,
                    _ => class.line_start <= func.line_start && func.line_end <= class.line_end,
                }
            })
            .collect();
        candidates.sort_by_key(|(i, class)| {
            evidence
                .and_then(|e| e.classes.get(*i))
                .map(|(start, end)| end - start)
                .unwrap_or(class.line_end - class.line_start)
        });
        let extent = |(i, class): &(usize, &codegraph_parser_api::ClassEntity)| {
            evidence
                .and_then(|e| e.classes.get(*i))
                .map(|(start, end)| end - start)
                .unwrap_or(class.line_end - class.line_start)
        };
        let owner = if !candidates.is_empty()
            && (candidates.len() == 1 || extent(&candidates[0]) < extent(&candidates[1]))
        {
            Some(class_ids[candidates[0].0])
        } else {
            None
        };
        if owner.is_none() {
            let node = graph
                .get_node(function_ids[index])
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            graph
                .update_node_properties(
                    function_ids[index],
                    node.properties
                        .clone()
                        .with("class_owner_status", "external_or_ambiguous"),
                )
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
        graph
            .add_edge(
                owner.unwrap_or(file_id),
                function_ids[index],
                EdgeType::Contains,
                PropertyMap::new(),
            )
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // Add traits (pure abstract classes in C++)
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
        if !trait_entity.required_methods.is_empty() {
            let method_names: Vec<String> = trait_entity
                .required_methods
                .iter()
                .map(|m| m.name.clone())
                .collect();
            props = props.with("required_methods", method_names);
        }

        let trait_id = graph
            .add_node(NodeType::Interface, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        node_map.insert(trait_entity.name.clone(), trait_id);
        trait_ids.push(trait_id);

        // Link trait to file
        graph
            .add_edge(file_id, trait_id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // Private include placeholders never reuse function/class/file name entries.
    let mut include_nodes: HashMap<String, NodeId> = HashMap::new();
    // Add import nodes and relationships
    for (position, import) in ir.imports.iter().enumerate() {
        let imported_module = &import.imported;

        // Create or get import node
        let import_id = if let Some(&existing_id) = include_nodes.get(imported_module) {
            existing_id
        } else {
            let mut props = PropertyMap::new()
                .with("name", imported_module.clone())
                .with("is_external", "true")
                .with("owner_path", file_path.display().to_string());

            // Mark system includes (#include <...>)
            if import.alias.as_deref() == Some("system") {
                props = props.with("is_system", "true");
            }

            let id = graph
                .add_node(NodeType::Module, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            include_nodes.insert(imported_module.clone(), id);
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
        // the line of the `#include`
        if let Some(line) = evidence.and_then(|ast| ast.include_lines.get(position)) {
            edge_props = edge_props.with("line", *line as i64);
        }
        // the namespace the `#include` is written in
        if let Some(namespace) = evidence.and_then(|ast| ast.include_namespaces.get(position)).filter(|n| !n.is_empty()) {
            edge_props = edge_props.with("namespace", namespace.clone());
        }
        graph
            .add_edge(file_id, import_id, EdgeType::Imports, edge_props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    if let Some(evidence) = evidence {
        crate::evidence::map_calls(ir, graph, file_path, &function_ids, evidence)?;
    } else {
        // Add call relationships
        let mut unresolved_calls: HashMap<String, Vec<String>> = HashMap::new();

        for call in &ir.calls {
            if let Some(&caller_id) = node_map.get(&call.caller) {
                if let Some(&callee_id) = node_map.get(&call.callee) {
                    let edge_props = PropertyMap::new()
                        .with("call_site_line", call.call_site_line as i64)
                        .with("is_direct", call.is_direct);

                    graph
                        .add_edge(caller_id, callee_id, EdgeType::Calls, edge_props)
                        .map_err(|e| ParserError::GraphError(e.to_string()))?;
                } else {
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
    }

    // Add inheritance relationships
    // the child of a relation is the Class of its own base clause, by position (the
    // visitor records a class's relations together with its `base_classes`); by name only when they do not line up
    let mut children: Vec<usize> = Vec::new();
    for (index, class) in ir.classes.iter().enumerate() {
        children.extend(std::iter::repeat_n(index, class.base_classes.len()));
    }
    let positional = children.len() == ir.inheritance.len()
        && ir.inheritance.iter().zip(&children).all(|(r, &i)| ir.classes[i].name == r.child);
    // bases this file does not declare, for the server's cross-file pass
    let mut unresolved_bases: HashMap<NodeId, Vec<String>> = HashMap::new();
    for (relation, inheritance) in ir.inheritance.iter().enumerate() {
        let child = positional.then(|| children[relation]);
        let child_id = match child {
            Some(index) => class_ids.get(index).copied(),
            None => node_map.get(&inheritance.child).copied(),
        };
        let Some(child_id) = child_id else { continue };
        let bases = base_classes(ir, &class_ids, evidence, child, &inheritance.child, &inheritance.parent);
        let declared_here = ir.classes.iter().any(|c| c.name == inheritance.parent
            || c.name.rsplit("::").next() == Some(inheritance.parent.as_str()));
        if bases.is_empty() && !declared_here {
            let written: String = inheritance.parent.split_whitespace().collect();
            if !written.is_empty() {
                unresolved_bases.entry(child_id).or_default().push(written);
            }
        }
        for (parent_id, conditional) in bases
        {
            let mut edge_props = PropertyMap::new().with("order", inheritance.order as i64);
            if let Some(condition) = conditional {
                edge_props = edge_props.with("conditional", condition);
            }
            graph
                .add_edge(child_id, parent_id, EdgeType::Extends, edge_props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    for (child_id, bases) in unresolved_bases {
        if let Ok(node) = graph.get_node(child_id) {
            let props = node.properties.clone().with("cpp_unresolved_bases", bases);
            graph.update_node_properties(child_id, props).map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // Add implementation relationships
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

    // Macro declarations are source structures, never callable definitions.
    if let Some(evidence) = evidence {
        for declaration in &evidence.structures {
            let mut properties = PropertyMap::new()
                .with("name", declaration.name.clone())
                .with("path", file_path.display().to_string())
                .with("language", "cpp")
                .with("source_scope_kind", declaration.source_kind.clone())
                .with("parse_status", "partial")
                .with("declaration_start_byte", declaration.start_byte as i64)
                .with("declaration_end_byte", declaration.end_byte as i64)
                .with("line_start", declaration.line_start as i64)
                .with("line_end", declaration.line_end as i64);
            if let Some(parent) = &declaration.parent_class {
                properties = properties.with("parent_class", parent.clone());
            }
            let id = graph
                .add_node(NodeType::Generic, properties)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            let mut owners: Vec<_> = ir
                .classes
                .iter()
                .enumerate()
                .filter(|(i, class)| {
                    declaration.parent_class.as_ref() == Some(&class.name)
                        && evidence.classes.get(*i).is_some_and(|&(start, end)| {
                            start <= declaration.start_byte && declaration.end_byte <= end
                        })
                })
                .collect();
            owners.sort_by_key(|(i, _)| evidence.classes[*i].1 - evidence.classes[*i].0);
            let class_owner = owners
                .first()
                .filter(|(i, _)| {
                    owners.get(1).is_none_or(|(j, _)| {
                        evidence.classes[*i].1 - evidence.classes[*i].0
                            < evidence.classes[*j].1 - evidence.classes[*j].0
                    })
                })
                .map(|(i, _)| class_ids[*i])
                .unwrap_or(file_id);
            let owner = declaration
                .caller_index
                .and_then(|i| function_ids.get(i).copied())
                .unwrap_or(class_owner);
            graph
                .add_edge(owner, id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // type aliases and prototypes, searchable by name. Added after every in-file resolution and
    // never in `node_map`: no call, reference, inheritance or include targets them (`is_signature`).
    if let Some(evidence) = evidence {
        for declaration in &evidence.symbol_declarations {
            let qualified = if declaration.scope.is_empty() {
                declaration.name.clone()
            } else {
                format!("{}::{}", declaration.scope, declaration.name)
            };
            let mut props = PropertyMap::new()
                .with("name", declaration.name.clone())
                .with("qualified_name", qualified)
                .with("path", file_path.display().to_string())
                .with("language", "cpp")
                .with("signature", declaration.signature.clone())
                .with("line_start", declaration.line_start as i64)
                .with("line_end", declaration.line_end as i64)
                .with("references_tracked", false);
            if !declaration.scope.is_empty() {
                props = props.with("lexical_scope", declaration.scope.clone());
            }
            // the enclosing class node, by its exact source range
            let class_owner = declaration.class_range.and_then(|range| {
                evidence.classes.iter().position(|r| *r == range).and_then(|i| class_ids.get(i).copied())
            });
            if class_owner.is_some() {
                props = props.with("parent_class", declaration.scope.clone());
            }
            let node_type = match declaration.kind {
                crate::declarations::DeclarationKind::TypeAlias => {
                    props = props.with("visibility", "public");
                    if !declaration.conditions.is_empty() {
                        props = props.with("cpp_conditions", declaration.conditions.clone());
                    }
                    if !declaration.parameters.is_empty() {
                        props = props.with("cpp_template_parameters", declaration.parameters.clone());
                    }
                    if !declaration.type_annotation.is_empty() {
                        props = props.with("cpp_alias_target", declaration.type_annotation.clone());
                    }
                    NodeType::Type
                }
                crate::declarations::DeclarationKind::Prototype => {
                    props = props
                        .with("visibility", if declaration.is_static { "private" } else { "public" })
                        .with("is_static", declaration.is_static)
                        .with("is_signature", true);
                    if declaration.is_extern {
                        props = props.with("is_extern", true);
                    }
                    if let Some(linkage) = &declaration.linkage {
                        props = props.with("linkage", linkage.clone());
                    }
                    NodeType::Function
                }
                // a data member, as the fields of C# and C (`Variable`, `is_field`)
                crate::declarations::DeclarationKind::Field => {
                    props = props
                        .with("visibility", declaration.visibility)
                        .with("is_static", declaration.is_static)
                        .with("is_field", true)
                        .with("type_annotation", declaration.type_annotation.clone());
                    if let [class] = &declaration.parameters[..] {
                        props = props.with("cpp_field_class", class.clone());
                    }
                    NodeType::Variable
                }
            };
            let id = graph
                .add_node(node_type, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            graph
                .add_edge(class_owner.unwrap_or(file_id), id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // every `#define` of the file, a search-only `Generic` declaration contained by the file
    // (never in a name map: no call or reference targets it)
    if let Some(evidence) = evidence {
        for definition in &evidence.macro_symbols {
            let mut props = PropertyMap::new()
                .with("name", definition.name.clone())
                .with("qualified_name", definition.name.clone())
                .with("path", file_path.display().to_string())
                .with("language", "cpp")
                .with("cpp_kind", "macro")
                .with("macro_kind", if definition.function_like { "function" } else { "object" })
                .with("signature", definition.signature())
                .with("line_start", definition.line_start as i64)
                .with("line_end", definition.line_end as i64)
                .with("visibility", "public")
                .with("is_macro", true)
                .with("references_tracked", false);
            if evidence.macro_alternatives.contains(&definition.name) {
                props = props.with("cpp_beside_function", true);
            }
            if definition.function_like {
                props = props.with("parameters", definition.parameters.clone());
            }
            // the braces the replacement list opens and closes
            if let Some(effect) = &definition.brace_effect {
                props = props.with("cpp_brace_effect", effect.clone());
            }
            if let Some(call) = &definition.call {
                props = props.with("cpp_macro_call", call.clone());
            }
            if let Some(body) = &definition.body {
                props = props.with("cpp_macro_body", body.clone());
            }
            if let Some(value) = &definition.value {
                props = props.with("cpp_macro_value", value.clone());
            }
            let conditions = definition.conditions_text();
            if !conditions.is_empty() {
                props = props.with("cpp_conditions", conditions);
            }
            // the identifier an object-like macro expands to
            if let Some(identifier) = &definition.identifier {
                props = props.with("cpp_macro_identifier", identifier.clone());
            }
            let id = graph
                .add_node(NodeType::Generic, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            graph
                .add_edge(file_id, id, EdgeType::Contains, PropertyMap::new())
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


/// the Class node of a base class of `child` in this file; functions
/// (constructors included) are never bases. The base is looked up as C++ does from the scope of the child, innermost
/// scope first (`ns::D : B` -> `ns::D::B`, `ns::B`, then `B`); the first scope declaring a class of that name decides,
/// and only a unique class there (its definition, when forward declarations accompany it) is the base. A base
/// written with template arguments is first looked up as written (an explicit specialization of the file,
/// `formatter<std::tm, Char>`), then without its arguments (`public B<C>` -> the class template `B`). When no scope
/// declares it and the child is an explicit specialization (whose name is not qualified by its namespace), a unique
/// class of the file whose qualified name ends with `::B` is the base. A name that is a template parameter of the child or of a
/// class enclosing it is not a class of the file.
/// `A && !(B)` of a branch key.
fn key_text(key: &crate::evidence::BranchKey) -> String {
    key.iter().map(|(c, taken)| if *taken { c.clone() } else { format!("!({c})") }).collect::<Vec<_>>().join(" && ")
}

/// the base(s) of `child` (class index `child_index`) for `base`: the unique class,
/// or, when the lookup finds several definitions in the deciding scope, (1) the one in the branch holding the child,
/// (2) every one if the child is in none of their branches and they are pairwise in mutually exclusive branches;
/// each with the condition of its branch.
fn base_classes(
    ir: &CodeIR,
    class_ids: &[NodeId],
    evidence: Option<&crate::evidence::Evidence>,
    child_index: Option<usize>,
    child: &str,
    base: &str,
) -> Vec<(NodeId, Option<String>)> {
    let found = match base_class(ir, class_ids, child, base) {
        Ok(found) => return found.into_iter().map(|id| (id, None)).collect(),
        Err(found) => found,
    };
    let (Some(evidence), Some(child_index)) = (evidence, child_index) else { return Vec::new() };
    let (Some(child_branch), Some(&(child_start, _))) =
        (evidence.class_branches.get(child_index), evidence.classes.get(child_index))
    else {
        return Vec::new();
    };
    let mut branches = Vec::new();
    for &i in &found {
        match evidence.class_branches.get(i).and_then(|(b, _)| b.clone()) {
            Some(branch) => branches.push((i, branch)),
            // a definition outside any branch next to conditional ones: nothing proves which
            None => return Vec::new(),
        }
    }
    let holds = |(start, end, key): &(usize, usize, crate::evidence::BranchKey)| {
        (*start <= child_start && child_start < *end)
            || child_branch.1.contains(key)
            || crate::preproc_logic::implies(&child_branch.1, key)
    };
    let holding: Vec<&(usize, (usize, usize, crate::evidence::BranchKey))> =
        branches.iter().filter(|(_, b)| holds(b)).collect();
    if let [(i, (_, _, key))] = holding.as_slice() {
        return class_ids.get(*i).map(|id| vec![(*id, Some(key_text(key)))]).unwrap_or_default();
    }
    if !holding.is_empty() {
        return Vec::new();
    }
    let exclusive = |a: &crate::evidence::BranchKey, b: &crate::evidence::BranchKey| {
        a.iter().any(|(c, t)| b.iter().any(|(d, u)| c == d && t != u))
    };
    for (x, (_, (_, _, a))) in branches.iter().enumerate() {
        for (_, (_, _, b)) in branches.iter().skip(x + 1) {
            if !exclusive(a, b) {
                return Vec::new();
            }
        }
    }
    branches
        .iter()
        .filter_map(|(i, (_, _, key))| class_ids.get(*i).map(|id| (*id, Some(key_text(key)))))
        .collect()
}

/// Ok(the unique base class, if any), or Err(the class indices of the several definitions the deciding
/// scope declares: decides between them).
fn base_class(ir: &CodeIR, class_ids: &[NodeId], child: &str, base: &str) -> Result<Option<NodeId>, Vec<usize>> {
    fn normalized(name: &str) -> String {
        name.split_whitespace().collect()
    }
    /// the outer scopes of a qualified name, split at `::` outside template arguments, innermost first
    fn outer_scopes(name: &str) -> Vec<&str> {
        let mut depth = 0usize;
        let mut cuts = Vec::new();
        let bytes = name.as_bytes();
        for (i, b) in bytes.iter().enumerate() {
            match b {
                b'<' => depth += 1,
                b'>' => depth = depth.saturating_sub(1),
                b':' if depth == 0 && bytes.get(i + 1) == Some(&b':') && (i == 0 || bytes[i - 1] != b':') => cuts.push(i),
                _ => {}
            }
        }
        cuts.iter().rev().map(|&i| &name[..i]).collect()
    }
    /// the unique class among `found` (definitions first), or Err(the several definitions)
    fn unique(ir: &CodeIR, class_ids: &[NodeId], found: Vec<usize>) -> Result<Option<NodeId>, Vec<usize>> {
        let defined: Vec<usize> = found.iter().copied().filter(|i| ir.classes[*i].body_prefix.is_some()).collect();
        let several = defined.len() > 1;
        match (if defined.is_empty() { found } else { defined }).as_slice() {
            [only] => Ok(class_ids.get(*only).copied()),
            all if several => Err(all.to_vec()),
            _ => Ok(None),
        }
    }
    let written = normalized(base);
    let written = written.strip_prefix("typename").filter(|_| base.trim_start().starts_with("typename ")).unwrap_or(&written);
    let global = written.starts_with("::");
    let written = written.trim_start_matches("::");
    let Some(plain) = crate::evidence::without_template_arguments(written) else { return Ok(None) };
    if plain.is_empty() || plain.split("::").any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')) {
        return Ok(None);
    }
    let child = normalized(child);
    let mut scopes = vec![child.as_str()];
    scopes.extend(outer_scopes(&child));
    scopes.push("");
    let first = plain.split("::").next().unwrap_or(&plain);
    if !global && ir.classes.iter().any(|c| scopes.contains(&normalized(&c.name).as_str()) && c.type_parameters.iter().any(|p| p == first)) {
        return Ok(None);
    }
    let names: Vec<String> = ir.classes.iter().map(|c| normalized(&c.name)).collect();
    let mut spellings = Vec::new();
    if written != plain {
        spellings.push(written.to_owned());
    }
    spellings.push(plain.clone());
    for spelling in &spellings {
        let lookups: Vec<String> = if global {
            vec![spelling.clone()]
        } else {
            scopes.iter().map(|s| if s.is_empty() { spelling.clone() } else { format!("{s}::{spelling}") }).collect()
        };
        for key in lookups {
            if key == child {
                continue;
            }
            let found: Vec<usize> = names.iter().enumerate().filter(|(_, n)| **n == key).map(|(i, _)| i).collect();
            if !found.is_empty() {
                return unique(ir, class_ids, found);
            }
        }
    }
    // only an explicit specialization (`iterator_buffer<T*, T, fixed_buffer_traits>`) has an unknown namespace
    if global || !child.contains('<') || !outer_scopes(&child).is_empty() {
        return Ok(None);
    }
    let suffix = format!("::{plain}");
    let found: Vec<usize> = names.iter().enumerate().filter(|(_, n)| n.ends_with(&suffix) && **n != child).map(|(i, _)| i).collect();
    if found.is_empty() {
        return Ok(None);
    }
    // the namespace of a specialization is unknown: several candidates are never decided by branches
    unique(ir, class_ids, found).or(Ok(None))
}

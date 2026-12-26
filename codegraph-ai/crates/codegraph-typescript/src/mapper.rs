// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Resolves imports and calls using module-binding evidence, keeps
//   module provenance and rejects homonyms of local symbols, normalizes import paths, adds prototype facts, and
//   rewrites the related tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper for converting CodeIR to CodeGraph nodes and edges

use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{CodeIR, FileInfo, ParserError};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Resolve a relative import path to an absolute path
///
/// Given a file path like `/src/extension.ts` and an import like `./toolManager`,
/// returns `/src/toolManager` (without extension, as TypeScript imports don't include it)
/// `this.m(…)` in a class context, `x.m(…)` with `x` an instance binding (`new C`, `x: C`),
/// or `C.m(…)` with `C` a value the import pass may prove a class (static members).
fn ts_receiver(evidence: &crate::evidence::Evidence, site: &crate::evidence::CallEvidence, reason: Option<&str>) -> Option<serde_json::Value> {
    // `new a.B(…)` constructs `a.B`: not a member call
    if site.kind == "new" {
        return None;
    }
    let (head, member) = site.raw_callee.split_once('.')?;
    let ident = |x: &str| !x.is_empty() && x.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');
    if !ident(head) || !ident(member) {
        return None;
    }
    if head == "this" {
        let (start, is_static) = site.owner.and_then(|o| evidence.functions[o].this_context)?;
        return Some(serde_json::json!({"classStart": start, "static": is_static, "member": member}));
    }
    if let Some(class) = evidence.instance_class_at(head, site.range.start) {
        return Some(serde_json::json!({"type": class, "member": member, "static": false}));
    }
    (reason == Some("missing_binding")).then(|| serde_json::json!({"value": head, "member": member, "static": true}))
}

pub(crate) fn resolve_import_path(importing_file: &Path, import_path: &str) -> Option<PathBuf> {
    // Skip external/package imports (don't start with . or /)
    if !import_path.starts_with('.') && !import_path.starts_with('/') {
        return None;
    }

    // Get the directory containing the importing file
    let parent_dir = importing_file.parent()?;

    if !import_path.starts_with("./")
        && !import_path.starts_with("../")
        && !import_path.starts_with('/')
    {
        return None;
    }

    // normalize every component, including ./../ and
    // internal parent steps. No filesystem lookup or source rewriting.
    let joined = parent_dir.join(import_path);
    let mut resolved = PathBuf::new();
    for component in joined.components() {
        use std::path::Component;
        match component {
            Component::CurDir => {}
            Component::ParentDir => match resolved.components().next_back() {
                Some(Component::Normal(_)) => {
                    resolved.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => return None,
                _ => resolved.push(".."),
            },
            _ => resolved.push(component.as_os_str()),
        }
    }
    Some(resolved)
}

/// Normalize a path for matching (remove extension, convert to canonical form)
fn normalize_path_for_matching(path: &Path) -> String {
    let path_str = path.to_string_lossy();
    // Declaration suffixes precede source suffixes; remove exactly one suffix.
    let without_ext = [
        ".d.mts", ".d.cts", ".d.ts", ".mts", ".cts", ".mjs", ".cjs", ".tsx", ".jsx", ".ts", ".js",
    ]
    .iter()
    .find_map(|extension| path_str.strip_suffix(extension))
    .unwrap_or(&path_str);
    without_ext.to_string()
}


pub fn ir_to_graph_with_evidence(
    ir: &CodeIR,
    graph: &mut CodeGraph,
    file_path: &Path,
    evidence: &crate::evidence::Evidence,
) -> Result<FileInfo, ParserError> {
    assert_eq!(evidence.functions.len(), ir.functions.len());
    assert_eq!(evidence.calls.len(), ir.calls.len());
    assert_eq!(evidence.classes.len(), ir.classes.len());
    map_graph(ir, graph, file_path, Some(evidence))
}

fn map_graph(
    ir: &CodeIR,
    graph: &mut CodeGraph,
    file_path: &Path,
    evidence: Option<&crate::evidence::Evidence>,
) -> Result<FileInfo, ParserError> {
    let mut node_map: HashMap<String, NodeId> = HashMap::new();
    let mut import_modules: HashMap<String, NodeId> = HashMap::new();
    let mut function_ids = Vec::new();
    let mut class_ids = Vec::new();
    let mut trait_ids = Vec::new();
    let mut import_ids = Vec::new();
    // (name, id, is type declaration, line_start, line_end).
    let mut declared: Vec<(String, NodeId, bool, usize, usize)> = Vec::new();

    // Create module/file node
    let file_id = if let Some(ref module) = ir.module {
        let mut props = PropertyMap::new()
            .with("name", module.name.clone())
            .with("path", module.path.clone())
            .with("language", module.language.clone())
            .with("import_statement_count", ir.imports.len() as i64)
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
        let file_name = file_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        let props = PropertyMap::new()
            .with("name", file_name.clone())
            .with("path", file_path.display().to_string())
            .with("import_statement_count", ir.imports.len() as i64)
            .with("language", "typescript");

        let id = graph
            .add_node(NodeType::CodeFile, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        node_map.insert(file_name, id);
        id
    };

    if let Some(evidence) = evidence {
        if let Some(metadata) = &evidence.embedded {
            let node = graph
                .get_node(file_id)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            let props = node
                .properties
                .clone()
                .with("embedded_regions", metadata.to_string());
            graph
                .update_node_properties(file_id, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
        let node = graph
            .get_node(file_id)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        let props = node.properties.clone().with(
            "typescript_module_bindings",
            serde_json::to_string(&evidence.module).unwrap(),
        );
        graph
            .update_node_properties(file_id, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // Add classes
    for (class_index, class) in ir.classes.iter().enumerate() {
        let mut props = PropertyMap::new()
            .with("name", class.name.clone())
            .with("language", "typescript")
            .with("path", file_path.display().to_string())
            .with("line_start", class.line_start as i64)
            .with("line_end", class.line_end as i64)
            .with("visibility", class.visibility.clone());

        if let Some(ref body) = class.body_prefix {
            props = props.with("body_prefix", body.clone());
        }

        // the written `extends` clause (its edge proves the superclass)
        if let Some(base) = class.base_classes.first() {
            props = props.with("typescript_extends", base.clone());
        }
        if let Some(class) = evidence.and_then(|e| e.classes.get(class_index)) {
            props = props
                .with("typescript_member_names", class.member_names.clone())
                .with("typescript_overload_names", class.overload_names.clone());
            props = props
                .with("line_start", class.range.line as i64)
                .with("declaration_start_byte", class.range.start as i64)
                .with("declaration_end_byte", class.range.end as i64);
        }
        // decorators of the declaration and of its fields or parameters
        if let Some(uses) = evidence.and_then(|e| e.classes.get(class_index)).map(|c| &c.annotation_uses).filter(|u| !u.is_empty()) {
            let list: Vec<serde_json::Value> = uses.iter().map(|(element, annotation)| serde_json::json!({"element": element, "annotation": annotation})).collect();
            props = props.with("annotation_uses", serde_json::Value::Array(list).to_string());
        }
        let class_id = graph
            .add_node(NodeType::Class, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        node_map.insert(class.name.clone(), class_id);
        declared.push((class.name.clone(), class_id, true, class.line_start, class.line_end));
        class_ids.push(class_id);

        graph
            .add_edge(file_id, class_id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // Add functions
    for (function_index, func) in ir.functions.iter().enumerate() {
        let mut props = PropertyMap::new()
            .with("name", func.name.clone())
            .with("language", "typescript")
            .with("path", file_path.display().to_string())
            .with("signature", func.signature.clone())
            .with("line_start", func.line_start as i64)
            .with("line_end", func.line_end as i64)
            .with("is_async", func.is_async)
            .with("visibility", func.visibility.clone());

        if let Some(function) = evidence.and_then(|e| e.functions.get(function_index)) {
            // a function assigned to a member is named by it
            if let Some(qualified) = &function.assigned_qualified {
                props = props.with("qualified_name", qualified.clone());
            }
            if let Some(target) = &function.assigned_to {
                props = props.with("js_assigned_to", target.clone());
            }
            props = props
                .with("line_start", function.range.line as i64)
                .with("declaration_start_byte", function.range.start as i64)
                .with("declaration_end_byte", function.range.end as i64)
                .with("typescript_method_static", function.method_static)
                .with("typescript_callable_method", function.callable_method);
            if let Some(class_start) = function.class_start {
                props = props.with("typescript_class_start_byte", class_start as i64);
            }
            if let Some(callee) = &function.callback_of {
                props = props.with("callback_of", callee.clone());
                if let Some((role, each)) = crate::evidence::test_framework_role(callee) {
                    props = props
                        .with("test_framework_role", role)
                        .with("test_dynamic", each);
                    if let Some(title) = &function.test_title {
                        props = props.with("test_title", title.clone());
                    }
                }
            }
        }

        if let Some(ref body) = func.body_prefix {
            props = props.with("body_prefix", body.clone());
        }

        if !func.attributes.is_empty() {
            props = props.with("attributes", func.attributes.clone());
        }

        // HTTP handler detection: NestJS decorators (@Get, @Post, etc.)
        if let Some((method, route)) = detect_ts_http_decorator(&func.attributes) {
            props = props
                .with("http_method", method)
                .with("route", route)
                .with("is_entry_point", true);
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

        // decorators of the declaration and of its parameters
        if let Some(uses) = evidence.and_then(|e| e.functions.get(function_index)).map(|f| &f.annotation_uses).filter(|u| !u.is_empty()) {
            let list: Vec<serde_json::Value> = uses.iter().map(|(element, annotation)| serde_json::json!({"element": element, "annotation": annotation})).collect();
            props = props.with("annotation_uses", serde_json::Value::Array(list).to_string());
        }
        let func_id = graph
            .add_node(NodeType::Function, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        // a function named by a member or an object key is not a binding of the file: it
        // never shadows a module variable or a declaration of the same name in the name map
        if evidence.and_then(|e| e.functions.get(function_index)).map_or(true, |f| f.assigned_name.is_none()) {
            node_map.insert(func.name.clone(), func_id);
        }
        declared.push((func.name.clone(), func_id, false, func.line_start, func.line_end));
        function_ids.push(func_id);

        if let Some(parent) = evidence.and_then(|e| e.functions[function_index].owner) {
            graph
                .add_edge(
                    function_ids[parent],
                    func_id,
                    EdgeType::Contains,
                    PropertyMap::new(),
                )
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        } else if evidence.is_none() {
            if let Some((parent_scope, _)) = func.name.rsplit_once("::") {
                if let Some(&parent_id) = node_map.get(parent_scope) {
                    graph
                        .add_edge(parent_id, func_id, EdgeType::Contains, PropertyMap::new())
                        .map_err(|e| ParserError::GraphError(e.to_string()))?;
                }
            }
        }
        // Class identity comes from the enclosing AST, never its display name.
        if let Some(evidence) = evidence {
            if let Some(start) = evidence.functions[function_index].class_start {
                if let Some(index) = evidence
                    .classes
                    .iter()
                    .position(|class| class.range.start == start)
                {
                    graph
                        .add_edge(
                            class_ids[index],
                            func_id,
                            EdgeType::Contains,
                            PropertyMap::new(),
                        )
                        .map_err(|e| ParserError::GraphError(e.to_string()))?;
                }
            }
            graph
                .add_edge(file_id, func_id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        } else if let Some(ref parent_class) = func.parent_class {
            if let Some(&class_id) = node_map.get(parent_class) {
                graph
                    .add_edge(class_id, func_id, EdgeType::Contains, PropertyMap::new())
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            } else {
                graph
                    .add_edge(file_id, func_id, EdgeType::Contains, PropertyMap::new())
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            }
        } else {
            graph
                .add_edge(file_id, func_id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // Add interfaces
    for interface in &ir.traits {
        let props = PropertyMap::new()
            .with("name", interface.name.clone())
            .with("language", "typescript")
            .with("path", file_path.display().to_string())
            .with("line_start", interface.line_start as i64)
            .with("line_end", interface.line_end as i64)
            .with("visibility", interface.visibility.clone());

        let trait_id = graph
            .add_node(NodeType::Interface, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        node_map.insert(interface.name.clone(), trait_id);
        declared.push((interface.name.clone(), trait_id, true, interface.line_start, interface.line_end));
        trait_ids.push(trait_id);

        graph
            .add_edge(file_id, trait_id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // Add import nodes and relationships
    for import in &ir.imports {
        let imported_module = &import.imported;

        // Try to resolve relative imports to actual file paths
        let resolved_path = resolve_import_path(file_path, imported_module);
        let normalized_resolved = resolved_path
            .as_ref()
            .map(|p| normalize_path_for_matching(p));

        // Keep owner-scoped module identities stable regardless of parse order.
        // Global binding resolution happens only after all files have been parsed.
        let mut edge_props = PropertyMap::new().with("source_module", imported_module.clone());
        if let Some(ref alias) = import.alias {
            edge_props = edge_props.with("alias", alias.clone());
        }
        if import.is_wildcard {
            edge_props = edge_props.with("is_wildcard", "true");
        }
        if !import.symbols.is_empty() {
            edge_props = edge_props.with("symbols", import.symbols.clone());
        }

        // Store resolved path for cross-file resolution
        if let Some(ref resolved) = normalized_resolved {
            edge_props = edge_props.with("resolved_path", resolved.clone());
        }

        // Imported symbols are resolved later against their declared module;
        // a local function with the same name is never evidence of an import.
        // Also create edge to the module/file node (for module-level tracking)
        let import_id = if let Some(&existing_id) = import_modules.get(imported_module) {
            existing_id
        } else {
            // Create a placeholder module node for unresolved/external imports
            let is_external = resolved_path.is_none();
            let props = PropertyMap::new()
                .with("name", imported_module.clone())
                .with("is_external", is_external);

            let id = graph
                .add_node(NodeType::Module, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            import_modules.insert(imported_module.clone(), id);
            id
        };

        import_ids.push(import_id);

        graph
            .add_edge(file_id, import_id, EdgeType::Imports, edge_props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // Add call relationships
    // Track unresolved calls per caller for cross-file resolution
    let mut unresolved_calls: std::collections::HashMap<NodeId, Vec<serde_json::Value>> =
        std::collections::HashMap::new();
    // the `this.n()` sites decided on a prototype, per caller, for the repository pass
    let mut prototype_sites: std::collections::HashMap<NodeId, Vec<serde_json::Value>> = std::collections::HashMap::new();

    for (ordinal, call) in ir.calls.iter().enumerate() {
        let site = evidence.and_then(|e| e.calls.get(ordinal));
        let caller_id = if let Some(site) = site {
            Some(
                site.owner
                    .map(|owner| function_ids[owner])
                    .unwrap_or(file_id),
            )
        } else {
            node_map.get(&call.caller).copied()
        };
        if let Some(caller_id) = caller_id {
            let local_callee = if call.callee.contains('.') || call.callee.contains("::") {
                None
            } else {
                let mut scope = Some(call.caller.as_str());
                let mut found = None;
                while let Some(current_scope) = scope {
                    let qualified = format!("{current_scope}::{}", call.callee);
                    if let Some(&id) = node_map.get(&qualified) {
                        found = Some(id);
                        break;
                    }
                    scope = current_scope.rsplit_once("::").map(|(parent, _)| parent);
                }
                found
            };
            let shadowed = evidence.is_none()
                && ir
                    .functions
                    .iter()
                    .find(|f| f.name == call.caller)
                    .is_some_and(|f| f.parameters.iter().any(|p| p.name == call.callee));
            let callee = if shadowed || !call.is_direct {
                None
            } else {
                local_callee.or_else(|| node_map.get(&call.callee).copied())
            };
            let mut prototype_resolved = false;
            // decided on an instance binding
            let mut instance_resolved = false;
            // (owner, kind) of a `this.n()` site decided on a prototype
            let mut prototype_entry: Option<(String, &str)> = None;
            let callee = if let (Some(evidence), Some(site)) = (evidence, site) {
                if shadowed || !call.is_direct {
                    None
                } else {
                    let local_name = call.callee.as_str();
                    let mut candidates = Vec::new();
                    if site.raw_callee.starts_with("this.") {
                        if let Some((class_start, is_static)) = site
                            .owner
                            .and_then(|owner| evidence.functions[owner].this_context)
                        {
                            candidates.extend(
                                evidence
                                    .functions
                                    .iter()
                                    .enumerate()
                                    .filter(|(index, function)| {
                                        function.class_start == Some(class_start)
                                            && function.method_static == is_static
                                            && function.callable_method
                                            && ir.functions[*index].name == local_name
                                    })
                                    .map(|(index, _)| function_ids[index]),
                            );
                        } else if let Some(function) = site.owner.map(|owner| &evidence.functions[owner]) {
                            let declared_once = |name: &String| {
                                evidence.functions.iter().filter(|f| f.constructor_name.as_ref() == Some(name)).count() == 1
                                    && !evidence.classes.iter().any(|c| c.binding_name.as_ref() == Some(name))
                            };
                            // `this` of a constructor `X` declared once, with members
                            let prototype_owner = function
                                .prototype_this
                                .clone()
                                .or_else(|| {
                                    function
                                        .constructor_this
                                        .clone()
                                        .filter(|name| declared_once(name) && evidence.prototypes.has_members(name))
                                })
                                .filter(|_| !evidence.this_members.contains(local_name));
                            if let Some(owner) = prototype_owner {
                                // `this.n()` with `this` of `X` resolves to the
                                // function assigned to `X.prototype.n` of this file, if written once on a closed
                                // prototype.
                                let member = format!("{owner}.prototype.{local_name}");
                                if evidence.prototypes.closed_member(&owner, &member) {
                                    candidates.extend(
                                        evidence
                                            .functions
                                            .iter()
                                            .enumerate()
                                            .filter(|(_, function)| function.assigned_to.as_deref() == Some(member.as_str()))
                                            .map(|(index, _)| function_ids[index]),
                                    );
                                }
                                prototype_resolved = true;
                                prototype_entry = Some((owner.clone(), "member"));
                            }
                            // in a constructor `X` (declared once, with prototype members or
                            // `new X` in the file), the function of the top-level `this.n = …` of its body written
                            // before the site, when `n` is assigned through `this.` once in the file and
                            // `X.prototype.n` is not written (both ⇒ unresolved).
                            let constructor = function.prototype_this.is_none().then(|| function.constructor_this.clone()).flatten().filter(|name| {
                                declared_once(name)
                                    && (evidence.prototypes.has_members(name)
                                        || evidence.calls.iter().any(|c| c.kind == "new" && c.raw_callee == *name))
                            });
                            if let Some(owner) = constructor.filter(|_| evidence.this_member_counts.get(local_name) == Some(&1)) {
                                let target = format!("this.{local_name}");
                                let own: Vec<_> = evidence
                                    .functions
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, f)| {
                                        f.assigned_to.as_deref() == Some(target.as_str())
                                            && f.own_member.as_ref().is_some_and(|(x, end)| *x == owner && *end <= site.range.start)
                                    })
                                    .map(|(index, _)| function_ids[index])
                                    .collect();
                                if !own.is_empty() {
                                    prototype_resolved = true;
                                    prototype_entry = Some((owner.clone(), "own"));
                                    if evidence.prototypes.members.contains_key(&format!("{owner}.prototype.{local_name}")) {
                                        candidates.clear();
                                    } else {
                                        candidates.extend(own);
                                    }
                                }
                            }
                        }
                    } else if let Some(class_name) = site
                        .raw_callee
                        .split_once('.')
                        .filter(|(head, member)| {
                            !head.is_empty()
                                && head.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
                                && !member.is_empty()
                                && member.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
                        })
                        .and_then(|(head, _)| evidence.instance_class_at(head, site.range.start))
                    {
                        // `x.m()` with `x` a visible, unshadowed `const x = new C(…)` and `C` a
                        // class declared once in this file: the own instance method `m` of `C`, if unique
                        let member = site.raw_callee.split_once('.').map(|(_, m)| m).unwrap_or("");
                        let classes: Vec<_> =
                            evidence.classes.iter().filter(|c| c.binding_name.as_deref() == Some(class_name)).collect();
                        if let [class] = classes.as_slice() {
                            candidates.extend(
                                evidence
                                    .functions
                                    .iter()
                                    .enumerate()
                                    .filter(|(index, function)| {
                                        function.class_start == Some(class.range.start)
                                            && !function.method_static
                                            && function.callable_method
                                            && ir.functions[*index].name.rsplit("::").next() == Some(member)
                                    })
                                    .map(|(index, _)| function_ids[index]),
                            );
                            instance_resolved = !candidates.is_empty();
                        }
                    } else if !local_name.contains('.') && !local_name.contains("::") {
                        let mut scoped = Vec::new();
                        for (index, function) in evidence.functions.iter().enumerate() {
                            if function.binding_name.as_deref() == Some(local_name) {
                                if let Some(scope) = function
                                    .binding_scope
                                    .as_ref()
                                    .filter(|scope| scope.contains(site.range.start))
                                {
                                    scoped.push((scope.end - scope.start, function_ids[index]));
                                }
                                if let Some(metadata) = &evidence.embedded {
                                    let in_template = metadata["expressions"]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .any(|r| {
                                            r["startByte"].as_u64().is_some_and(|start| {
                                                start as usize <= site.range.start
                                            }) && r["endByte"]
                                                .as_u64()
                                                .is_some_and(|end| site.range.end <= end as usize)
                                        });
                                    let visible = metadata["templateBindings"]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .any(|b| {
                                            b["startByte"].as_u64()
                                                == Some(function.range.start as u64)
                                                && b["endByte"].as_u64()
                                                    == Some(function.range.end as u64)
                                        });
                                    if in_template && visible {
                                        scoped.push((usize::MAX, function_ids[index]));
                                    }
                                }
                            }
                            if function.self_name.as_deref() == Some(local_name)
                                && function.range.contains(site.range.start)
                            {
                                scoped.push((
                                    function.range.end - function.range.start,
                                    function_ids[index],
                                ));
                            }
                        }
                        if let Some(nearest) = scoped.iter().map(|(size, _)| *size).min() {
                            candidates.extend(
                                scoped
                                    .into_iter()
                                    .filter(|(size, _)| *size == nearest)
                                    .map(|(_, id)| id),
                            );
                        }
                        if candidates.is_empty() && site.kind == "new" {
                            let mut scoped_classes = Vec::new();
                            for (index, class) in evidence.classes.iter().enumerate() {
                                if class.binding_name.as_deref() == Some(local_name)
                                    && class.binding_scope.contains(site.range.start)
                                {
                                    scoped_classes.push((
                                        class.binding_scope.end - class.binding_scope.start,
                                        class_ids[index],
                                    ));
                                }
                                if class.self_name.as_deref() == Some(local_name)
                                    && class.range.contains(site.range.start)
                                {
                                    scoped_classes.push((
                                        class.range.end - class.range.start,
                                        class_ids[index],
                                    ));
                                }
                            }
                            if let Some(nearest) =
                                scoped_classes.iter().map(|(size, _)| *size).min()
                            {
                                candidates.extend(
                                    scoped_classes
                                        .into_iter()
                                        .filter(|(size, _)| *size == nearest)
                                        .map(|(_, id)| id),
                                );
                            }
                        }
                    }
                    if candidates.len() == 1 {
                        Some(candidates[0])
                    } else {
                        None
                    }
                }
            } else {
                callee
            };
            let site_id = site.map(|site| site.id(file_path)).unwrap_or_else(|| {
                format!(
                    "{}:{}:{}:{ordinal}",
                    file_path.display(),
                    call.caller,
                    call.call_site_line
                )
            });
            if let (Some((owner, kind)), Some(site)) = (&prototype_entry, site) {
                // the site as it is when unresolved, and the file-local decision
                let mut unresolved = serde_json::json!({
                    "callee": call.callee, "line": call.call_site_line, "callSiteId": site_id,
                    "isDirect": false, "reason": "unknown_receiver",
                });
                site.unresolved(&mut unresolved);
                prototype_sites.entry(caller_id).or_default().push(serde_json::json!({
                    "owner": owner, "member": call.callee, "kind": kind, "site": unresolved,
                    "target": callee.map(|id| id as u64),
                }));
            }
            if let Some(callee_id) = callee {
                // Both caller and callee are in this file - create direct edge
                let edge_props = PropertyMap::new()
                    .with("call_site_line", call.call_site_line as i64)
                    .with("call_site_id", site_id.clone())
                    .with("resolution_status", "resolved_static")
                    .with("resolver_evidence_version", 1i64)
                    .with(
                        "resolver",
                        if prototype_resolved {
                            "typescript_prototype_this_v1"
                        } else if instance_resolved {
                            "typescript_instance_new_v1"
                        } else {
                            "typescript_lexical_v1"
                        },
                    )
                    .with("binding", call.callee.clone())
                    .with("is_direct", call.is_direct);

                let edge_props = site
                    .map(|site| site.properties(edge_props.clone()))
                    .unwrap_or(edge_props);
                graph
                    .add_edge(caller_id, callee_id, EdgeType::Calls, edge_props)
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            } else {
                // Callee not found in this file - store for cross-file resolution
                let mut unresolved = serde_json::json!({
                    "callee": call.callee,
                    "line": call.call_site_line,
                    "callSiteId": site_id,
                    "isDirect": call.is_direct && !shadowed && !site.is_some_and(|site|site.raw_callee.starts_with("this.")),
                    "reason": if site.is_some_and(|site|site.raw_callee.starts_with("this.")) {"unknown_receiver"} else if shadowed {"shadowed_binding"} else if !call.is_direct {"indirect"} else {"missing_binding"},
                });
                if let Some(site) = site {
                    site.unresolved(&mut unresolved);
                    // the class the receiver is proved to have, for the repository pass
                    if let Some(receiver) = evidence.and_then(|e| ts_receiver(e, site, unresolved["reason"].as_str())) {
                        unresolved["tsReceiver"] = receiver;
                    }
                }
                unresolved_calls
                    .entry(caller_id)
                    .or_default()
                    .push(unresolved);
            }
        }
    }

    // prototype sites per caller and prototype facts of the file for the repository pass
    /// How the file writes `X.prototype`, its constructors and classes, heritage forms and own `this.n`
    /// assignments, for the repository pass of the server (`javascript_prototypes`); None when there is none.
    fn prototype_facts_json(evidence: &crate::evidence::Evidence) -> Option<String> {
        let facts = &evidence.prototypes;
        let mut owners = serde_json::Map::new();
        let mut names: Vec<&String> = facts.first.keys().collect();
        names.sort();
        for owner in names {
            let prefix = format!("{owner}.prototype.");
            let members: serde_json::Map<String, serde_json::Value> = facts
                .members
                .iter()
                .filter_map(|(k, c)| k.strip_prefix(&prefix).map(|m| (m.to_owned(), serde_json::json!(c))))
                .collect();
            owners.insert(
                owner.clone(),
                serde_json::json!({
                    "members": members, "closed": facts.closed(owner),
                    "wholes": facts.wholes.get(owner).map(Vec::len).unwrap_or(0), "at": facts.first[owner],
                }),
            );
        }
        if owners.is_empty() && facts.heritage.is_empty() && facts.dynamic.is_empty() {
            return None;
        }
        let once = |name: &String| {
            evidence.functions.iter().filter(|f| f.constructor_name.as_ref() == Some(name)).count() == 1
                && !evidence.classes.iter().any(|c| c.binding_name.as_ref() == Some(name))
        };
        let mut declared: Vec<String> = evidence.functions.iter().filter_map(|f| f.constructor_name.clone()).filter(once).collect();
        declared.extend(
            facts
                .classes
                .keys()
                .filter(|c| evidence.classes.iter().filter(|e| e.binding_name.as_ref() == Some(*c)).count() == 1)
                .cloned(),
        );
        declared.sort();
        declared.dedup();
        let mut this_members: Vec<&String> = evidence.this_members.iter().collect();
        this_members.sort();
        let heritage: Vec<serde_json::Value> = facts.heritage.iter().map(|(c, p, at)| serde_json::json!([c, p, at])).collect();
        let mut value = serde_json::json!({
            "owners": owners, "declared": declared, "heritage": heritage, "classes": facts.classes.iter().collect::<std::collections::BTreeMap<_, _>>(),
            "thisMembers": this_members,
        });
        // unprovable chains and chains cut by an object literal
        for (key, names) in [("dynamic", &facts.dynamic), ("literals", &facts.literals)] {
            if !names.is_empty() {
                let mut names: Vec<&String> = names.iter().collect();
                names.sort();
                value[key] = serde_json::json!(names);
            }
        }
        Some(value.to_string())
    }
    for (caller_id, entries) in prototype_sites {
        if let Ok(node) = graph.get_node(caller_id) {
            let props = node.properties.clone().with("typescript_prototype_sites", serde_json::to_string(&entries).unwrap_or_default());
            let _ = graph.update_node_properties(caller_id, props);
        }
    }
    if let Some(facts) = evidence.and_then(prototype_facts_json) {
        if let Ok(node) = graph.get_node(file_id) {
            let props = node.properties.clone().with("typescript_prototype_facts", facts);
            let _ = graph.update_node_properties(file_id, props);
        }
    }

    // Store unresolved calls on caller nodes for post-processing
    for (caller_id, call_sites) in unresolved_calls {
        {
            if let Ok(node) = graph.get_node(caller_id) {
                let unresolved_names: Vec<String> = call_sites
                    .iter()
                    .filter_map(|call| call.get("callee").and_then(|value| value.as_str()))
                    .map(str::to_owned)
                    .collect();
                let mut new_props = node
                    .properties
                    .clone()
                    .with("unresolved_calls", unresolved_names)
                    .with("unresolved_count", call_sites.len() as i64)
                    .with(
                        "unresolved_call_sites",
                        serde_json::to_string(&call_sites).unwrap_or_default(),
                    );
                if evidence.is_some() {
                    new_props = new_props.with(
                        "typescript_original_unresolved_call_sites",
                        serde_json::to_string(&call_sites).unwrap(),
                    );
                }
                let _ = graph.update_node_properties(caller_id, new_props);
            }
        }
    }

    // `extends`/`implements` of each class and interface declaration. The target is
    // the unique same-named class/interface of this file; a name this file does not declare waits on the
    // child (`unresolved_supertypes`) for the import-proven cross-file resolution; ambiguity never links.
    let mut supertypes: Vec<(NodeId, &str, &str, usize)> = Vec::new();
    for (class, &id) in ir.classes.iter().zip(&class_ids) {
        supertypes.extend(class.base_classes.iter().enumerate().map(|(i, p)| (id, p.as_str(), "extends", i)));
        supertypes.extend(class.implemented_traits.iter().enumerate().map(|(i, p)| (id, p.as_str(), "implements", i)));
    }
    for (interface, &id) in ir.traits.iter().zip(&trait_ids) {
        supertypes.extend(interface.parent_traits.iter().enumerate().map(|(i, p)| (id, p.as_str(), "extends", i)));
    }
    let mut unresolved_supertypes: HashMap<NodeId, Vec<serde_json::Value>> = HashMap::new();
    for &(child_id, parent, kind, order) in &supertypes {
        let targets: Vec<_> = declared.iter().filter(|d| d.2 && d.0 == parent).collect();
        match targets.as_slice() {
            [target] if target.1 != child_id => {
                let edge_type = if kind == "extends" { EdgeType::Extends } else { EdgeType::Implements };
                graph
                    .add_edge(child_id, target.1, edge_type, PropertyMap::new().with("order", order as i64))
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            }
            [] => unresolved_supertypes
                .entry(child_id)
                .or_default()
                .push(serde_json::json!({ "name": parent, "kind": kind, "order": order })),
            _ => {}
        }
    }
    for (child_id, pending) in unresolved_supertypes {
        if let Ok(node) = graph.get_node(child_id) {
            let props = node
                .properties
                .clone()
                .with("unresolved_supertypes", serde_json::to_string(&pending).unwrap());
            let _ = graph.update_node_properties(child_id, props);
        }
    }

    // Relations of an IR not built by the visitor (no supertypes on its entities): by name in this file.
    let in_entities = |child: &str, parent: &str, kind: &str| {
        ir.classes.iter().any(|c| {
            c.name == child
                && (kind == "extends" && c.base_classes.iter().any(|p| p == parent)
                    || kind == "implements" && c.implemented_traits.iter().any(|p| p == parent))
        }) || kind == "extends" && ir.traits.iter().any(|t| t.name == child && t.parent_traits.iter().any(|p| p == parent))
    };
    for inheritance in &ir.inheritance {
        if in_entities(&inheritance.child, &inheritance.parent, "extends") {
            continue;
        }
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

    // Add type reference relationships (creates References edges).
    // the referrer is the unique same-named declaration spanning
    // the reference line, the type the unique same-named class/interface of this
    // file; ambiguity creates no edge. Missing types wait for import-proven resolution.
    let mut unresolved_type_refs: Vec<(NodeId, String)> = Vec::new();
    for type_ref in &ir.type_references {
        let referrers: Vec<_> = declared
            .iter()
            .filter(|d| d.0 == type_ref.referrer && d.3 <= type_ref.line_number && type_ref.line_number <= d.4)
            .collect();
        let [referrer] = referrers.as_slice() else { continue };
        let types: Vec<_> = declared.iter().filter(|d| d.2 && d.0 == type_ref.type_name).collect();
        match types.as_slice() {
            [target] => {
                let _ = graph.add_edge(referrer.1, target.1, EdgeType::References, PropertyMap::new());
            }
            [] => unresolved_type_refs.push((referrer.1, type_ref.type_name.clone())),
            _ => {}
        }
    }

    // Store unresolved type refs on referrer nodes for post-processing
    for (referrer_id, type_name) in unresolved_type_refs {
        if let Ok(node) = graph.get_node(referrer_id) {
            let mut all: Vec<String> = node
                .properties
                .get_string_list_compat("unresolved_type_refs")
                .unwrap_or_default();
            if !all.contains(&type_name) {
                all.push(type_name);
                let new_props = node.properties.clone().with("unresolved_type_refs", all);
                let _ = graph.update_node_properties(referrer_id, new_props);
            }
        }
    }

    // Add implementation relationships
    for impl_rel in &ir.implementations {
        if in_entities(&impl_rel.implementor, &impl_rel.trait_name, "implements") {
            continue;
        }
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

    // module-scope variables with a non-function value, searchable by name. References to them are not
    // extracted, so unused-code analysis must not read "no incoming edge" as "unused".
    for variable in evidence.map(|e| e.variables.as_slice()).unwrap_or_default() {
        // a function or class of the same name already represents the binding; an interface of the same name does not
        // (`interface X` merged with `const X`)
        if node_map.get(&variable.name).is_some_and(|id| graph.get_node(*id).is_ok_and(|n| n.node_type != NodeType::Interface)) {
            continue;
        }
        let mut props = PropertyMap::new()
            .with("name", variable.name.clone())
            .with("qualified_name", variable.name.clone())
            .with("language", "typescript")
            .with("path", file_path.display().to_string())
            .with("line_start", variable.line_start as i64)
            .with("line_end", variable.line_end as i64)
            .with("exported", variable.exported)
            .with("visibility", if variable.exported { "public" } else { "private" })
            .with("declaration_keyword", variable.keyword.clone())
            .with("references_tracked", false);
        if let Some(annotation) = &variable.type_annotation {
            props = props.with("type_annotation", annotation.clone());
        }
        let variable_id = graph
            .add_node(NodeType::Variable, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        node_map.entry(variable.name.clone()).or_insert(variable_id);
        graph
            .add_edge(file_id, variable_id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    // type aliases and interface method signatures, searchable by name. They are added after every
    // in-file resolution and never enter `node_map`, so no call, inheritance or reference can target them.
    for declaration in evidence.map(|e| e.declarations.as_slice()).unwrap_or_default() {
        use crate::evidence::DeclarationKind;
        let (node_type, qualified, container) = match &declaration.kind {
            DeclarationKind::TypeAlias => (NodeType::Type, declaration.name.clone(), file_id),
            DeclarationKind::MethodSignature { owner, owner_line } => {
                let interface = ir.traits.iter().position(|t| &t.name == owner && t.line_start == *owner_line);
                let class = ir.classes.iter().position(|c| &c.name == owner && c.line_start == *owner_line);
                let owner_id = interface
                    .map(|index| trait_ids[index])
                    .or_else(|| class.and_then(|index| class_ids.get(index).copied()))
                    .unwrap_or(file_id);
                (NodeType::Function, if owner.is_empty() { declaration.name.clone() } else { format!("{owner}.{}", declaration.name) }, owner_id)
            }
            DeclarationKind::FunctionSignature => (NodeType::Function, declaration.name.clone(), file_id),
        };
        let mut props = PropertyMap::new()
            .with("name", declaration.name.clone())
            .with("qualified_name", qualified)
            .with("language", "typescript")
            .with("path", file_path.display().to_string())
            .with("line_start", declaration.line_start as i64)
            .with("line_end", declaration.line_end as i64)
            .with("exported", declaration.exported)
            .with("visibility", if declaration.exported { "public" } else { "private" })
            .with("references_tracked", false);
        if node_type == NodeType::Function {
            props = props.with("is_signature", true);
        }
        let declaration_id = graph
            .add_node(node_type, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        graph
            .add_edge(container, declaration_id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    Ok(FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions: function_ids,
        classes: class_ids,
        traits: trait_ids,
        imports: import_ids,
        parse_time: Duration::ZERO,
        line_count: 0,
        byte_count: 0,
    })
}

/// Detect HTTP handler decorators for TypeScript/JavaScript.
///
/// NestJS: @Get(), @Post('/path'), @Put(':id'), @Delete(), @Patch()
/// Also: @HttpCode, @Header are hints but not route-defining
fn detect_ts_http_decorator(attributes: &[String]) -> Option<(String, String)> {
    const HTTP_METHODS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options"];

    for attr in attributes {
        let lower = attr.to_lowercase();

        // NestJS: Get(), Get('/path'), Post(), etc.
        for method in HTTP_METHODS {
            if lower.starts_with(method)
                && (lower.len() == method.len()
                    || lower.as_bytes().get(method.len()) == Some(&b'('))
            {
                let route = extract_first_string(attr).unwrap_or_else(|| "/".to_string());
                return Some((method.to_uppercase(), route));
            }
        }

        // Express-style: app.get, router.get — but these are call patterns, not decorators
        // Handled separately if needed
    }

    None
}

/// Extract the first quoted string from a decorator argument like `Get('/users/:id')`
fn extract_first_string(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\'' || bytes[i] == b'"' {
            let quote = bytes[i];
            let start = i + 1;
            i += 1;
            while i < bytes.len() && bytes[i] != quote {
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

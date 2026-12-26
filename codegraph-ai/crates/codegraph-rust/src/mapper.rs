// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Builds graph nodes and edges using scopes, trait-impl methods,
//   annotations, enum variants and the new extractor attributes; extends the unit tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper for converting CodeIR to CodeGraph nodes and edges
//!
//! This module handles the conversion of the intermediate representation (IR)
//! into actual graph nodes and edges in the CodeGraph database.

use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{ClassEntity, CodeIR, FileInfo, ParserError};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

fn scope(function: &codegraph_parser_api::FunctionEntity) -> &str {
    attribute_scope(&function.attributes)
}
/// Method of an `impl Trait for T` block.
fn is_trait_impl_method(function: &codegraph_parser_api::FunctionEntity) -> bool {
    function.attributes.iter().any(|a| a.starts_with("codegraph_impl_trait="))
}
fn attribute_scope(attributes: &[String]) -> &str {
    attributes
        .iter()
        .find_map(|a| a.strip_prefix("codegraph_scope="))
        .unwrap_or("")
}
/// `annotation_uses` from the visitor's `codegraph_annotation=<element>|<attribute>` markers.
fn annotation_uses(attributes: &[String]) -> Option<String> {
    let uses: Vec<serde_json::Value> = attributes
        .iter()
        .filter_map(|a| a.strip_prefix("codegraph_annotation="))
        .filter_map(|a| a.split_once('|'))
        .map(|(element, annotation)| serde_json::json!({"element": element, "annotation": annotation}))
        .collect();
    (!uses.is_empty()).then(|| serde_json::Value::Array(uses).to_string())
}
fn identity(function: &codegraph_parser_api::FunctionEntity) -> String {
    [
        scope(function),
        function.parent_class.as_deref().unwrap_or(""),
        function.name.as_str(),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("::")
}

/// Convert CodeIR to graph nodes and edges, returning FileInfo
pub fn ir_to_graph(
    ir: &CodeIR,
    graph: &mut CodeGraph,
    file_path: &Path,
) -> Result<FileInfo, ParserError> {
    let crate_root = file_path
        .ancestors()
        .skip(1)
        .take(8)
        .find(|p| p.join("Cargo.toml").is_file())
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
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
            .with("rust_crate_root", crate_root.clone())
            .with("line_count", module.line_count as i64)
            .with(
                "import_statement_count",
                ir.imports
                    .iter()
                    .filter(|i| !i.importer.starts_with("mod_declaration"))
                    .count() as i64,
            )
            .with("resolver_evidence_version", 1i64);

        if let Some(ref doc) = module.doc_comment {
            props = props.with("doc", doc.clone());
        }
        // inline module scopes, read by the cross-file path resolver.
        let inline_modules: Vec<&str> = module
            .attributes
            .iter()
            .filter_map(|a| a.strip_prefix(crate::visitor::INLINE_MODULE_ATTRIBUTE))
            .collect();
        if !inline_modules.is_empty() {
            props = props.with("rust_inline_modules", serde_json::to_string(&inline_modules).unwrap());
        }
        // what the grammar could not read is missing, and the file says so
        if let Some(error) = module.attributes.iter().find_map(|a| a.strip_prefix(crate::visitor::PARTIAL_ATTRIBUTE)) {
            props = props.with("parse_status", "partial").with("parse_error", error.to_owned());
        }

        let id = graph
            .add_node(NodeType::CodeFile, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        node_map.insert(module.name.clone(), id);
        id
    } else {
        // Create a default file node
        let file_name = file_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        let props = PropertyMap::new()
            .with("name", file_name.clone())
            .with("path", file_path.display().to_string())
            .with("language", "rust");

        let id = graph
            .add_node(NodeType::CodeFile, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        node_map.insert(file_name, id);
        id
    };

    // Add functions
    for func in &ir.functions {
        let mut props = PropertyMap::new()
            .with("name", func.name.clone())
            .with("path", file_path.display().to_string())
            .with("language", "rust")
            .with("rust_crate_root", crate_root.clone())
            .with("qualified_name", identity(func))
            .with("lexical_scope", scope(func))
            .with("syntactic_discriminator", func.line_start as i64)
            .with("owner", func.parent_class.clone().unwrap_or_default())
            .with("resolver_evidence_version", 1i64)
            .with("signature", func.signature.clone())
            .with("visibility", func.visibility.clone())
            .with("line_start", func.line_start as i64)
            .with("line_end", func.line_end as i64)
            .with("is_async", func.is_async)
            .with("is_static", func.is_static)
            .with("is_abstract", func.is_abstract)
            .with("is_test", func.is_test);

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

        if let Some(ref doc) = func.doc_comment {
            props = props.with("doc", doc.clone());
        }
        if let Some(ref return_type) = func.return_type {
            props = props.with("return_type", return_type.clone());
        }
        if let Some(ref body) = func.body_prefix {
            props = props.with("body_prefix", body.clone());
        }
        // a method of `impl Trait for T` is never the inherent method a receiver chain names
        if let Some(trait_name) = func.attributes.iter().find_map(|a| a.strip_prefix("codegraph_impl_trait=")) {
            props = props.with("rust_impl_trait", trait_name.to_owned());
        }

        if let Some(uses) = annotation_uses(&func.attributes) {
            props = props.with("annotation_uses", uses);
        }
        let func_id = graph
            .add_node(NodeType::Function, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        node_map.insert(func.name.clone(), func_id);
        function_ids.push(func_id);

        // Link function to file or parent class
        if let Some(ref parent_class) = func.parent_class {
            // This is a method - link to class if it exists
            if let Some(&class_id) = node_map.get(parent_class) {
                graph
                    .add_edge(class_id, func_id, EdgeType::Contains, PropertyMap::new())
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            } else {
                // Parent class not yet in map, link to file for now
                graph
                    .add_edge(file_id, func_id, EdgeType::Contains, PropertyMap::new())
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            }
        } else {
            // Top-level function - link to file
            graph
                .add_edge(file_id, func_id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // (name, lexical scope, node) of every Class/Interface.
    let mut types: Vec<(&str, &str, NodeId)> = Vec::new();

    // Add classes (structs/enums)
    for class in &ir.classes {
        let mut props = PropertyMap::new()
            .with("name", class.name.clone())
            .with("language", "rust")
            .with("rust_crate_root", crate_root.clone())
            .with("qualified_name", class.name.clone())
            .with("path", file_path.display().to_string())
            .with("visibility", class.visibility.clone())
            .with("line_start", class.line_start as i64)
            .with("line_end", class.line_end as i64)
            .with("is_abstract", class.is_abstract)
            .with("is_interface", class.is_interface)
            .with("lexical_scope", attribute_scope(&class.attributes));

        if let Some(ref doc) = class.doc_comment {
            props = props.with("doc", doc.clone());
        }
        if let Some(ref body) = class.body_prefix {
            props = props.with("body_prefix", body.clone());
        }

        // the declared variants of an enum (constructor sources and patterns)
        if let Some(variants) = class.attributes.iter().find_map(|a| a.strip_prefix("codegraph_variants=")) {
            props = props.with("rust_variants", variants.to_owned());
        }
        if !class.type_parameters.is_empty() {
            props = props.with("type_parameters", class.type_parameters.join(", "));
        }
        // declared types of the named fields, read by the receiver-type resolver
        let fields: serde_json::Map<String, serde_json::Value> = class
            .fields
            .iter()
            .filter_map(|f| Some((f.name.clone(), serde_json::Value::from(f.type_annotation.clone()?))))
            .collect();
        if !fields.is_empty() {
            props = props.with("rust_fields", serde_json::Value::Object(fields).to_string());
        }

        if let Some(uses) = annotation_uses(&class.attributes) {
            props = props.with("annotation_uses", uses);
        }
        let class_id = graph
            .add_node(NodeType::Class, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        node_map.insert(class.name.clone(), class_id);
        class_ids.push(class_id);
        types.push((class.name.as_str(), attribute_scope(&class.attributes), class_id));

        // Link class to file
        graph
            .add_edge(file_id, class_id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;

        // one node per variant of the enum, contained by it
        add_enum_variants(graph, class, class_id, file_path, &crate_root)?;
    }

    // Add traits
    for trait_entity in &ir.traits {
        let mut props = PropertyMap::new()
            .with("name", trait_entity.name.clone())
            .with("language", "rust")
            .with("rust_crate_root", crate_root.clone())
            .with("qualified_name", trait_entity.name.clone())
            .with("path", file_path.display().to_string())
            .with("visibility", trait_entity.visibility.clone())
            .with("line_start", trait_entity.line_start as i64)
            .with("line_end", trait_entity.line_end as i64)
            .with("lexical_scope", attribute_scope(&trait_entity.attributes));

        if let Some(ref doc) = trait_entity.doc_comment {
            props = props.with("doc", doc.clone());
        }

        if let Some(uses) = annotation_uses(&trait_entity.attributes) {
            props = props.with("annotation_uses", uses);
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

        types.push((trait_entity.name.as_str(), attribute_scope(&trait_entity.attributes), trait_id));
    }

    // a name resolves only to a unique Class/Interface of the
    // same lexical scope; every relation is added once per (source, target).
    // a `type` alias of the same name and scope makes the name ambiguous (cfg alternatives).
    let aliases: std::collections::HashSet<(&str, &str)> = ir
        .module
        .iter()
        .flat_map(|m| m.attributes.iter())
        .filter_map(|a| a.strip_prefix(crate::visitor::TYPE_ALIAS_ATTRIBUTE))
        .filter_map(|a| a.split_once(crate::visitor::SCOPE_SEPARATOR))
        .collect();
    let unique = |name: &str, scope: &str, interface_only: bool| -> Option<NodeId> {
        if aliases.contains(&(scope, name)) {
            return None;
        }
        let candidates: Vec<NodeId> = types
            .iter()
            .filter(|(n, s, id)| *n == name && *s == scope && (!interface_only || trait_ids.contains(id)))
            .map(|(_, _, id)| *id)
            .collect();
        (candidates.len() == 1).then(|| candidates[0])
    };
    let mut linked: std::collections::HashSet<(NodeId, NodeId, &'static str)> = std::collections::HashSet::new();
    for (trait_entity, &trait_id) in ir.traits.iter().zip(trait_ids.iter()) {
        for parent in &trait_entity.parent_traits {
            if let Some(parent_id) = unique(parent, attribute_scope(&trait_entity.attributes), true) {
                if linked.insert((trait_id, parent_id, "extends")) {
                    graph
                        .add_edge(trait_id, parent_id, EdgeType::Extends, PropertyMap::new())
                        .map_err(|e| ParserError::GraphError(e.to_string()))?;
                }
            }
        }
    }

    // Add import nodes and relationships
    let mut module_map: HashMap<String, NodeId> = HashMap::new();
    for import in &ir.imports {
        let imported_module = &import.imported;
        let is_mod = import.importer.starts_with("mod_declaration");

        // Create or get module node
        // module nodes have their own map; a `mod env;` never
        // binds to a homonym function/class/trait of the file.
        let import_id = if let Some(&existing_id) = module_map.get(imported_module) {
            existing_id
        } else {
            // Determine if this is an external or internal module
            // mod declarations always reference local files
            let is_external = if is_mod {
                false
            } else {
                !imported_module.starts_with("super::")
                    && !imported_module.starts_with("crate::")
                    && !imported_module.starts_with("self::")
            };

            let bindings:Vec<_>=import.symbols.iter().map(|raw| {
                let (target,alias)=raw.split_once(" as ").unwrap_or((raw.as_str(),""));
                let bound=if alias.is_empty() {target.rsplit("::").next().unwrap_or(target)} else {alias};
                let class=if ["std::","core::","alloc::"].iter().any(|p|target.starts_with(p)) {"standard_library"}
                    else if ["crate::","super::","self::"].iter().any(|p|target.starts_with(p)) || is_mod {"internal_unresolved"} else {"unresolved_external"};
                serde_json::json!({"statement":imported_module,"binding":bound,"namespace":target,"alias":if alias.is_empty() {None} else {Some(alias)},
                    "classification":class,"resolvedPath":null,"resolutionStatus":"unresolved"})
            }).collect();
            let props = PropertyMap::new()
                .with("name", imported_module.clone())
                .with("language", "rust")
                .with("import_bindings", serde_json::to_string(&bindings).unwrap())
                .with("import_statement", imported_module.clone())
                .with("is_external", is_external)
                .with("is_mod_declaration", is_mod)
                .with("mod_path_attribute", import.importer.starts_with("mod_declaration_path_attribute"))
                // the literal file of `#[path = "…"] mod m;`
                .with("mod_path_value", import.importer.strip_prefix("mod_declaration_path_attribute=").unwrap_or("").to_owned())
                .with("mod_nested", import.importer == "mod_declaration_nested");

            let id = graph
                .add_node(NodeType::Module, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            module_map.insert(imported_module.clone(), id);
            id
        };

        import_ids.push(import_id);

        // Create import edge from file to module
        let mut edge_props = PropertyMap::new();
        if let Some(scope) = import.importer.strip_prefix("use_scope=") {
            edge_props = edge_props.with("use_scope", scope);
        }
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

    // Resolve each AST call site against its lexical declaration, never a
    // last-write-wins map of method names. Unknown receivers remain unresolved.
    let mut sites: HashMap<NodeId, Vec<serde_json::Value>> = HashMap::new();
    // ordinals of the sites read in macro token trees and receiver chains of method calls.
    let module_attributes = || ir.module.iter().flat_map(|m| m.attributes.iter());
    let macro_sites: std::collections::HashSet<usize> = module_attributes()
        .filter_map(|a| a.strip_prefix(crate::visitor::MACRO_SITE_ATTRIBUTE))
        .filter_map(|o| o.parse().ok())
        .collect();
    // argument positions of the sites of item-level macro invocations
    let item_macro_sites: HashMap<usize, serde_json::Value> = module_attributes()
        .filter_map(|a| a.strip_prefix(crate::visitor::ITEM_MACRO_SITE_ATTRIBUTE))
        .filter_map(|a| a.split_once(crate::visitor::SCOPE_SEPARATOR))
        .filter_map(|(o, info)| Some((o.parse().ok()?, serde_json::from_str(info).ok()?)))
        .collect();
    let item_macros: Vec<serde_json::Value> = module_attributes()
        .filter_map(|a| a.strip_prefix(crate::visitor::ITEM_MACRO_ATTRIBUTE))
        .filter_map(|m| serde_json::from_str(m).ok())
        .collect();
    if !item_macros.is_empty() {
        graph
            .update_node_properties(file_id, PropertyMap::new().with("rust_item_macros", serde_json::Value::from(item_macros).to_string()))
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    let receiver_chains: HashMap<usize, serde_json::Value> = module_attributes()
        .filter_map(|a| a.strip_prefix(crate::visitor::RECEIVER_CHAIN_ATTRIBUTE))
        .filter_map(|a| a.split_once(crate::visitor::SCOPE_SEPARATOR))
        .filter_map(|(o, chain)| Some((o.parse().ok()?, serde_json::from_str(chain).ok()?)))
        .collect();
    // names an explicit `use` binds inside fn bodies, by body scope.
    // Such a binding shadows the module's items for the calls of that body (and of the items
    // nested in it), so the lexical pass leaves those calls to the cross-file resolver.
    let inline_modules: std::collections::HashSet<&str> = ir
        .module
        .iter()
        .flat_map(|m| m.attributes.iter())
        .filter_map(|a| a.strip_prefix(crate::visitor::INLINE_MODULE_ATTRIBUTE))
        .collect();
    let mut body_uses: HashMap<&str, std::collections::HashSet<String>> = HashMap::new();
    for import in &ir.imports {
        let Some(scope) = import.importer.strip_prefix("use_scope=") else { continue };
        if scope.is_empty() || inline_modules.contains(scope) {
            continue;
        }
        for raw in &import.symbols {
            let (target, alias) = raw.split_once(" as ").map(|(t, a)| (t.trim(), Some(a.trim()))).unwrap_or((raw.trim(), None));
            let mut segments = target.rsplit("::");
            let last = segments.next().unwrap_or("");
            let name = match alias {
                Some(alias) => alias,
                None if last == "self" => segments.next().unwrap_or(""),
                None => last,
            };
            if name != "*" && name != "_" {
                body_uses.entry(scope).or_default().insert(name.to_owned());
            }
        }
    }
    let shadowed_by_body_use = |caller: &codegraph_parser_api::FunctionEntity, name: &str| -> bool {
        let mut current = match scope(caller) {
            "" => caller.name.clone(),
            prefix => format!("{prefix}::{}", caller.name),
        };
        loop {
            if inline_modules.contains(current.as_str()) {
                return false;
            }
            if body_uses.get(current.as_str()).is_some_and(|names| names.contains(name)) {
                return true;
            }
            match current.rsplit_once("::") {
                Some((parent, _)) => current = parent.to_owned(),
                None => return false,
            }
        }
    };
    for (ordinal, call) in ir.calls.iter().enumerate() {
        // sites of an item-level macro invocation belong to the file and are never resolved
        if call.caller == crate::visitor::FILE_MACRO_CALLER {
            let mut site = serde_json::json!({"callee":call.callee,"line":call.call_site_line,
                "callSiteId":format!("{}:0:{}:{ordinal}",file_path.display(),call.call_site_line),
                "reason":crate::visitor::IN_MACRO,"inMacro":true,"isDirect":false,"resolutionStatus":"unresolved",
                "candidateTargets":Vec::<NodeId>::new()});
            if let Some(info) = item_macro_sites.get(&ordinal) {
                site["itemMacro"] = info.clone();
            }
            sites.entry(file_id).or_default().push(site);
            continue;
        }
        let callers: Vec<_> = ir
            .functions
            .iter()
            .zip(function_ids.iter())
            .filter(|(f, _)| {
                f.name == call.caller
                    && f.line_start <= call.call_site_line
                    && f.line_end >= call.call_site_line
            })
            .collect();
        // Nested declarations select the narrowest containing owner.
        let Some((caller, &caller_id)) = callers
            .into_iter()
            .min_by_key(|(f, _)| f.line_end - f.line_start)
        else {
            continue;
        };
        // annotated sites (macro arguments of unproven
        // evaluation, `Self::m` values) keep their reason and never resolve.
        let annotation = (call.struct_type.as_deref() == Some(crate::visitor::RUST_SITE))
            .then(|| call.field_name.as_deref())
            .flatten();
        if annotation == Some("function_reference") {
            let targets: Vec<_> = ir
                .functions
                .iter()
                .zip(function_ids.iter())
                .filter(|(f, _)| {
                    f.name == call.callee
                        && caller.parent_class.is_some()
                        && f.parent_class == caller.parent_class
                        && scope(f) == scope(caller)
                })
                .map(|(_, id)| *id)
                .collect();
            if targets.is_empty() {
                // Constants and variants share the `Self::` path: not a call site.
                continue;
            }
            sites.entry(caller_id).or_default().push(serde_json::json!({"callee":call.callee,"line":call.call_site_line,
                "callSiteId":format!("{}:{}:{}:{ordinal}",file_path.display(),caller.line_start,call.call_site_line),
                "reason":"function_reference","resolutionStatus":"unresolved","candidateTargets":targets.into_iter().take(8).collect::<Vec<_>>() }));
            continue;
        }
        let local_name = if let Some(name) = call
            .callee
            .strip_prefix("self.")
            .or_else(|| call.callee.strip_prefix("Self::"))
        {
            caller
                .parent_class
                .as_ref()
                .map(|owner| (name, Some(owner.as_str())))
        } else if !call.callee.contains("::") && !call.callee.contains('.') {
            Some((call.callee.as_str(), None))
        } else {
            None
        };
        let head = call.callee.split("::").next().unwrap_or("");
        let shadowed = !call.callee.contains('.') && !call.callee.starts_with("Self::") && shadowed_by_body_use(caller, head);
        let candidates: Vec<_> = if shadowed {
            Vec::new()
        } else if let Some((name, owner)) = local_name {
            let mut targets: Vec<_> = ir
                .functions
                .iter()
                .zip(function_ids.iter())
                .filter(|(f, _)| {
                    f.name == name
                        && f.parent_class.as_deref() == owner
                        && scope(f) == scope(caller)
                        && !is_trait_impl_method(f)
                })
                .map(|(_, id)| *id)
                .collect();
            if owner.is_none() {
                let nested: Vec<_> = ir
                    .functions
                    .iter()
                    .zip(function_ids.iter())
                    .filter(|(f, _)| f.name == name && f.parent_class.is_none() && scope(f) == identity(caller))
                    .map(|(_, id)| *id)
                    .collect();
                if !nested.is_empty() {
                    targets = nested;
                }
            }
            targets
        } else if !call.callee.contains('.') {
            // Paths are relative to the caller's scope.
            let path = match scope(caller) {
                "" => call.callee.clone(),
                prefix => format!("{prefix}::{}", call.callee),
            };
            ir.functions
                .iter()
                .zip(function_ids.iter())
                .filter(|(f, _)| identity(f) == path && !is_trait_impl_method(f))
                .map(|(_, id)| *id)
                .collect()
        } else {
            Vec::new()
        };
        if call.is_direct && candidates.len() == 1 {
            let site_id = format!(
                "{}:{}:{}:{}:{}",
                file_path.display(),
                caller.line_start,
                call.call_site_line,
                call.callee,
                ordinal
            );
            graph
                .add_edge(
                    caller_id,
                    candidates[0],
                    EdgeType::Calls,
                    PropertyMap::new()
                        .with("call_site_line", call.call_site_line as i64)
                        .with("call_site_id", site_id)
                        .with("resolution_status", "resolved_static")
                        .with("resolver", "rust_lexical_v1")
                        .with("resolver_evidence_version", 1i64)
                        .with("binding", call.callee.clone()),
                )
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        } else {
            let mut site = serde_json::json!({"callee":call.callee,"line":call.call_site_line,
                "callSiteId":format!("{}:{}:{}:{ordinal}",file_path.display(),caller.line_start,call.call_site_line),
                "reason":if let Some(reason) = annotation {reason} else if !call.is_direct {"indirect"} else if call.callee.contains("::") {"unresolved_namespace"} else if call.callee.contains('.') {"unknown_receiver"} else {"missing_or_ambiguous_binding"},
                "resolutionStatus":"unresolved","candidateTargets":candidates.into_iter().take(8).collect::<Vec<_>>() });
            // a site read in a macro token tree; the receiver chain of a method call
            if macro_sites.contains(&ordinal) {
                site["inMacro"] = serde_json::Value::Bool(true);
            }
            if let Some(chain) = receiver_chains.get(&ordinal) {
                site["rustReceiver"] = chain.clone();
            }
            sites.entry(caller_id).or_default().push(site);
        }
    }
    for (id, pending) in sites {
        let mut names: Vec<_> = pending
            .iter()
            .filter_map(|site| site["callee"].as_str().map(str::to_owned))
            .collect();
        names.sort();
        names.dedup();
        if let Ok(node) = graph.get_node(id) {
            let props = node
                .properties
                .clone()
                .with("unresolved_count", pending.len() as i64)
                .with("unresolved_calls", names)
                .with(
                    "unresolved_call_sites",
                    serde_json::to_string(&pending).unwrap(),
                );
            graph
                .update_node_properties(id, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // Add type reference relationships (creates References edges). The referrer is
    // the exact entity (name and start line), never the last homonym.
    let mut unresolved_type_refs: Vec<(NodeId, Vec<String>)> = Vec::new();
    for type_ref in &ir.type_references {
        // The narrowest entity with that name containing the reference line (the
        // visitor reports the declaration's own start line).
        let line = type_ref.line_number;
        let referrer = ir
            .functions
            .iter()
            .zip(function_ids.iter())
            .filter(|(f, _)| f.name == type_ref.referrer && f.line_start <= line && line <= f.line_end)
            .min_by_key(|(f, _)| (f.line_end - f.line_start, std::cmp::Reverse(f.line_start)))
            .map(|(f, id)| (*id, scope(f)))
            .or_else(|| {
                ir.classes
                    .iter()
                    .zip(class_ids.iter())
                    .filter(|(c, _)| c.name == type_ref.referrer && c.line_start <= line && line <= c.line_end)
                    .min_by_key(|(c, _)| (c.line_end - c.line_start, std::cmp::Reverse(c.line_start)))
                    .map(|(c, id)| (*id, attribute_scope(&c.attributes)))
            });
        let Some((referrer_id, referrer_scope)) = referrer else { continue };
        let target = (!type_ref.type_name.contains("::"))
            .then(|| unique(&type_ref.type_name, referrer_scope, false))
            .flatten();
        match target {
            Some(type_id) => {
                if linked.insert((referrer_id, type_id, "references")) {
                    graph
                        .add_edge(referrer_id, type_id, EdgeType::References, PropertyMap::new())
                        .map_err(|e| ParserError::GraphError(e.to_string()))?;
                }
            }
            None => match unresolved_type_refs.iter_mut().find(|(id, _)| *id == referrer_id) {
                Some((_, names)) if names.contains(&type_ref.type_name) => {}
                Some((_, names)) => names.push(type_ref.type_name.clone()),
                None => unresolved_type_refs.push((referrer_id, vec![type_ref.type_name.clone()])),
            },
        }
    }
    for (referrer_id, names) in unresolved_type_refs {
        if let Ok(node) = graph.get_node(referrer_id) {
            let new_props = node.properties.clone().with("unresolved_type_refs", names);
            graph
                .update_node_properties(referrer_id, new_props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // Add implementation relationships: unqualified, non-generic trait and type
    // names unique in the impl's lexical scope.
    for impl_rel in &ir.implementations {
        let Some((impl_scope, type_name)) = impl_rel.implementor.split_once(crate::visitor::SCOPE_SEPARATOR) else { continue };
        let implementor = unique(type_name, impl_scope, false).filter(|id| class_ids.contains(id));
        let interface = unique(&impl_rel.trait_name, impl_scope, true);
        if let (Some(implementor_id), Some(trait_id)) = (implementor, interface) {
            if linked.insert((implementor_id, trait_id, "implements")) {
                graph
                    .add_edge(implementor_id, trait_id, EdgeType::Implements, PropertyMap::new())
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            }
        }
    }
    // an `impl Trait for T` whose trait is not a unique interface of the
    // impl's scope in this file keeps its trait path on the implementor for the cross-file resolver.
    let mut trait_impls: HashMap<NodeId, Vec<serde_json::Value>> = HashMap::new();
    for raw in module_attributes().filter_map(|a| a.strip_prefix(crate::visitor::IMPL_TRAIT_ATTRIBUTE)) {
        let Ok(reference) = serde_json::from_str::<serde_json::Value>(raw) else { continue };
        let (Some(type_name), Some(impl_scope), Some(trait_path)) =
            (reference["type"].as_str(), reference["scope"].as_str(), reference["trait"].as_str())
        else {
            continue;
        };
        let Some(implementor) = unique(type_name, impl_scope, false).filter(|id| class_ids.contains(id)) else { continue };
        if !trait_path.contains("::") && unique(trait_path, impl_scope, true).is_some() {
            continue; // linked in the file above
        }
        let entry = trait_impls.entry(implementor).or_default();
        let value = serde_json::json!({"trait": trait_path, "scope": impl_scope});
        if !entry.contains(&value) {
            entry.push(value);
        }
    }
    for (implementor, references) in trait_impls {
        if let Ok(node) = graph.get_node(implementor) {
            let props = node.properties.clone().with("rust_trait_impls", serde_json::to_string(&references).unwrap());
            graph
                .update_node_properties(implementor, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // Add inheritance relationships
    for inheritance in &ir.inheritance {
        if let (Some(&child_id), Some(&parent_id)) = (
            node_map.get(&inheritance.child),
            node_map.get(&inheritance.parent),
        ) {
            graph
                .add_edge(child_id, parent_id, EdgeType::Extends, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }

    // type aliases, associated types and `extern` fns, searchable by name. Added after every in-file
    // resolution and never in `node_map`: no call, reference or inheritance targets them (`is_signature`).
    let declarations = ir
        .module
        .iter()
        .flat_map(|m| m.attributes.iter())
        .filter_map(|a| a.strip_prefix(crate::visitor::DECLARATION_ATTRIBUTE))
        .filter_map(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
    for declaration in declarations {
        let text = |key: &str| declaration[key].as_str().unwrap_or("").to_owned();
        let (name, scope, owner) = (text("name"), text("scope"), text("owner"));
        let qualified = [scope.as_str(), owner.as_str(), name.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("::");
        let foreign = declaration["kind"] == "foreign_fn";
        let macro_rules = declaration["kind"] == "macro_rules";
        let visibility = text("visibility");
        let mut props = PropertyMap::new()
            .with("name", name.clone())
            .with("qualified_name", qualified)
            .with("lexical_scope", scope)
            .with("path", file_path.display().to_string())
            .with("language", "rust")
            .with("rust_crate_root", crate_root.clone())
            .with("line_start", declaration["lineStart"].as_i64().unwrap_or(0))
            .with("line_end", declaration["lineEnd"].as_i64().unwrap_or(0))
            .with("visibility", if visibility.is_empty() { "private".to_owned() } else { visibility })
            .with("references_tracked", false);
        if !owner.is_empty() {
            props = props.with("parent_class", owner.clone());
        }
        if let (Some(target), true) = (declaration["target"].as_str(), owner.is_empty()) {
            props = props.with("rust_alias_target", target.to_owned());
            if let Some(generics) = declaration["generics"].as_array() {
                props = props.with("type_parameters", generics.iter().filter_map(|g| g.as_str()).collect::<Vec<_>>().join(","));
            }
        }
        if foreign {
            props = props.with("is_signature", true).with("is_foreign", true);
        }
        // a `macro_rules!` is a search-only declaration with its rules (never a call target)
        if macro_rules {
            props = props
                .with("rust_kind", "macro_rules")
                .with("rust_macro_export", declaration["exported"].as_bool().unwrap_or(false))
                .with("rust_macro_rules", declaration["rules"].to_string());
        }
        let node_type = if foreign {
            NodeType::Function
        } else if macro_rules {
            NodeType::Generic
        } else {
            NodeType::Type
        };
        let id = graph
            .add_node(node_type, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        let container = (!owner.is_empty()).then(|| node_map.get(&owner).copied()).flatten().unwrap_or(file_id);
        graph
            .add_edge(container, id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    Ok(FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions: function_ids,
        classes: class_ids,
        traits: trait_ids,
        imports: import_ids,
        parse_time: Duration::ZERO, // Will be set by caller
        line_count: 0,              // Will be set by caller
        byte_count: 0,              // Will be set by caller
    })
}


/// the `EnumVariant` nodes of an enum: name, `Enum::Variant`, shape (`unit`, `tuple`, `struct`) and
/// the lines of the variant, each contained by the enum node.
fn add_enum_variants(
    graph: &mut CodeGraph,
    class: &ClassEntity,
    class_id: NodeId,
    file_path: &Path,
    crate_root: &str,
) -> Result<(), ParserError> {
    let attribute = |key: &str| class.attributes.iter().find_map(|a| a.strip_prefix(key)).and_then(|v| serde_json::from_str::<serde_json::Value>(v).ok());
    let (Some(serde_json::Value::Object(variants)), Some(spans)) = (attribute("codegraph_variants="), attribute("codegraph_variant_spans=")) else {
        return Ok(());
    };
    for (name, fields) in &variants {
        let shape = match fields {
            serde_json::Value::Array(_) => "tuple",
            serde_json::Value::Object(_) => "struct",
            _ => "unit",
        };
        let line = |i: usize| spans[name.as_str()][i].as_i64().unwrap_or(class.line_start as i64);
        let props = PropertyMap::new()
            .with("name", name.clone())
            .with("qualified_name", format!("{}::{name}", class.name))
            .with("path", file_path.display().to_string())
            .with("language", "rust")
            .with("rust_crate_root", crate_root.to_owned())
            .with("owner", class.name.clone())
            .with("visibility", class.visibility.clone())
            .with("line_start", line(0))
            .with("line_end", line(1))
            .with("rust_variant_shape", shape);
        let id = graph.add_node(NodeType::EnumVariant, props).map_err(|e| ParserError::GraphError(e.to_string()))?;
        graph.add_edge(class_id, id, EdgeType::Contains, PropertyMap::new()).map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    Ok(())
}

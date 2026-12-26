// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Walks definitions with scoped call extraction, adds Python 3.12
//   type alias statements, class decorators, effective callee and bare decorator calls, and computes semantic end
//   lines.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Python source code using tree-sitter
//!
//! This module parses Python source code and extracts entities and relationships
//! into a CodeIR representation.

use crate::config::ParserConfig;
use crate::visitor::{extract_decorators, extract_docstring};
use codegraph_parser_api::{
    truncate_body_prefix, CallRelation, ClassEntity, CodeIR, ComplexityBuilder, ComplexityMetrics,
    FunctionEntity, ImportRelation, InheritanceRelation, ModuleEntity, Parameter, TraitEntity,
    BODY_PREFIX_MAX_CHARS,
};
use std::path::Path;
use tree_sitter::{Node, Parser};

/// module attribute prefix of a `type X = ...` statement (Python 3.12), as JSON: a type of its own,
/// searchable, never a resolution target (the parser adds its node after the in-file maps).
pub(crate) const DECLARATION_ATTRIBUTE: &str = "codegraph_declaration=";

/// the declared name of a `type_alias_statement` (`type Alias = int`, `type Pair[T] = tuple[T, T]`).
fn type_alias_name<'a>(source: &'a [u8], node: Node) -> Option<&'a str> {
    let mut left = node.child_by_field_name("left")?;
    while left.kind() != "identifier" {
        left = left.named_child(0)?;
    }
    left.utf8_text(source).ok()
}

/// Apply a class extraction result to the IR
fn apply_class_extraction(ir: &mut CodeIR, extraction: Option<ClassExtraction>) {
    if let Some(ext) = extraction {
        for method in ext.methods {
            ir.add_function(method);
        }
        for call in ext.calls {
            ir.add_call(call);
        }
        for inh in ext.inheritance {
            ir.add_inheritance(inh);
        }
        if let Some(class) = ext.class {
            ir.add_class(class);
        }
        if let Some(trait_entity) = ext.trait_entity {
            ir.add_trait(trait_entity);
        }
    }
}

/// Extract all entities and relationships from Python source code
pub fn extract(source: &str, file_path: &Path, config: &ParserConfig) -> Result<CodeIR, String> {
    // Initialize tree-sitter parser
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .map_err(|e| format!("Failed to set language: {e}"))?;

    // Parse the source code
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| "Failed to parse".to_string())?;

    let root_node = tree.root_node();

    // Check for syntax errors
    if root_node.has_error() {
        // Find the first error node for better error reporting
        let mut cursor = root_node.walk();
        for child in root_node.children(&mut cursor) {
            if child.is_error() || child.has_error() {
                return Err(format!(
                    "Syntax error at line {}, column {}: {}",
                    child.start_position().row + 1,
                    child.start_position().column,
                    file_path.display()
                ));
            }
        }
        return Err(format!("Syntax error in {}", file_path.display()));
    }

    let source_bytes = source.as_bytes();

    let mut ir = CodeIR::new(file_path.to_path_buf());

    // Extract module entity
    let module_name = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("module")
        .to_string();

    let line_count = source.lines().count();
    let module = ModuleEntity::new(
        module_name.clone(),
        file_path.display().to_string(),
        "python",
    )
    .with_line_count(line_count);
    ir.set_module(module);

    walk_definitions(
        source_bytes,
        root_node,
        config,
        "",
        None,
        &module_name,
        &mut ir,
    );

    Ok(ir)
}

// lexical identities and recursive extraction, including conditional definitions.
fn walk_definitions(
    source: &[u8],
    node: Node,
    config: &ParserConfig,
    scope: &str,
    class_scope: Option<&str>,
    module: &str,
    ir: &mut CodeIR,
) {
    match node.kind() {
        "function_definition" => {
            if let Some(mut func) = extract_function(source, node, config, class_scope) {
                let qualified = if scope.is_empty() {
                    func.name.clone()
                } else {
                    format!("{}.{}", scope, func.name)
                };
                func.name = qualified.clone();
                if let Some(body) = node.child_by_field_name("body") {
                    for call in extract_calls_from_node(source, body, &qualified, func.line_start) {
                        ir.add_call(call);
                    }
                    walk_definitions(source, body, config, &qualified, None, module, ir);
                }
                ir.add_function(func);
            }
            return;
        }
        "class_definition" => {
            if let Some(mut ext) = extract_class(source, node, config) {
                let simple = node
                    .child_by_field_name("name")
                    .unwrap()
                    .utf8_text(source)
                    .unwrap();
                let qualified = if scope.is_empty() {
                    simple.to_string()
                } else {
                    format!("{}.{}", scope, simple)
                };
                if let Some(ref mut class) = ext.class {
                    class.name = qualified.clone();
                    class.methods.clear();
                }
                if let Some(ref mut trait_entity) = ext.trait_entity {
                    trait_entity.name = qualified.clone();
                }
                ext.methods.clear();
                ext.calls.clear();
                for inheritance in &mut ext.inheritance {
                    inheritance.child = qualified.clone();
                }
                apply_class_extraction(ir, Some(ext));
                if let Some(body) = node.child_by_field_name("body") {
                    walk_definitions(
                        source,
                        body,
                        config,
                        &qualified,
                        Some(&qualified),
                        module,
                        ir,
                    );
                }
            }
            return;
        }
        "type_alias_statement" => {
            if let (Some(name), Some(entity)) = (type_alias_name(source, node), ir.module.as_mut()) {
                let qualified = if scope.is_empty() { name.to_owned() } else { format!("{scope}.{name}") };
                let declaration = serde_json::json!({
                    "name": name,
                    "qualified": qualified,
                    "scope": scope,
                    "lineStart": node.start_position().row + 1,
                    "lineEnd": node.end_position().row + 1,
                    "visibility": python_visibility(name),
                    "signature": node.utf8_text(source).unwrap_or("").lines().next().unwrap_or("").trim(),
                });
                entity.attributes.push(format!("{DECLARATION_ATTRIBUTE}{declaration}"));
            }
            return;
        }
        "import_statement" => {
            for i in extract_import(source, node, module) {
                ir.add_import(i);
            }
        }
        "import_from_statement" | "future_import_statement" => {
            for i in extract_import_from(source, node, module) {
                ir.add_import(i);
            }
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        walk_definitions(source, child, config, scope, class_scope, module, ir);
    }
}

/// Find the actual function/class definition inside a decorated_definition
fn find_definition_in_decorated(node: Node) -> Option<Node> {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "function_definition" | "class_definition" => return Some(child),
            _ => {}
        }
    }
    None
}

// tree-sitter includes trailing comment extras in
// block/definition ranges. End at the last syntax token, preserving closing
// delimiters and multiline literals rather than trimming source text.
fn semantic_end_position(node: Node) -> tree_sitter::Point {
    for index in (0..node.child_count()).rev() {
        let child = node.child(index).unwrap();
        if child.kind() != "comment" {
            return semantic_end_position(child);
        }
    }
    node.end_position()
}

/// Extract a function entity from a function_definition node
fn extract_function(
    source: &[u8],
    node: Node,
    config: &ParserConfig,
    parent_class: Option<&str>,
) -> Option<FunctionEntity> {
    let name = node
        .child_by_field_name("name")
        .map(|n| n.utf8_text(source).unwrap_or("unknown").to_string())?;

    // Skip private functions if configured
    // In Python: _private is private, __mangled is name-mangled private
    // But __init__, __str__ (dunder methods) should be kept as they're special methods
    let is_dunder = name.starts_with("__") && name.ends_with("__") && name.len() > 4;
    if !config.include_private && name.starts_with('_') && !is_dunder {
        return None;
    }

    // Skip test functions if configured
    if !config.include_tests && (name.starts_with("test_") || name.starts_with("Test")) {
        return None;
    }

    let line_start = node.start_position().row + 1;
    let line_end = semantic_end_position(node).row + 1;

    // Check for async
    let is_async = has_async_keyword(source, node);

    // Extract parameters
    let parameters = extract_parameters(source, node);

    // Extract return type
    let return_type = node
        .child_by_field_name("return_type")
        .map(|n| n.utf8_text(source).unwrap_or("").to_string());

    // Extract docstring from body
    let doc_comment = node
        .child_by_field_name("body")
        .and_then(|body| extract_docstring(source, body));

    // Check decorators for staticmethod/classmethod
    let decorators = if let Some(parent) = node.parent() {
        if parent.kind() == "decorated_definition" {
            extract_decorators(source, parent)
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let is_static = decorators.iter().any(|d| d.contains("staticmethod"));
    let is_test = decorators
        .iter()
        .any(|d| d.contains("test") || d.contains("pytest"));

    // Calculate complexity
    let complexity = node
        .child_by_field_name("body")
        .map(|body| calculate_complexity_from_node(source, body));

    let mut func = FunctionEntity::new(&name, line_start, line_end);
    func.visibility = python_visibility(&name);
    func.parameters = parameters;
    func.return_type = return_type;
    func.doc_comment = doc_comment;
    func.is_async = is_async;
    func.is_static = is_static;
    func.is_test = is_test;
    func.attributes = decorators;
    func.complexity = complexity;
    func.body_prefix = node
        .child_by_field_name("body")
        .and_then(|b| b.utf8_text(source).ok())
        .filter(|t| !t.is_empty())
        .map(|t| truncate_body_prefix(t))
        .map(|t| t.to_string());

    if let Some(class_name) = parent_class {
        func.parent_class = Some(class_name.to_string());
    }

    Some(func)
}

/// Check if a function has async keyword
fn has_async_keyword(source: &[u8], node: Node) -> bool {
    // The function might be inside an async function definition
    if let Some(first_child) = node.child(0) {
        let text = first_child.utf8_text(source).unwrap_or("");
        return text == "async";
    }
    false
}

/// Extract parameters from a function's parameter list
fn extract_parameters(source: &[u8], node: Node) -> Vec<Parameter> {
    let mut params = Vec::new();

    if let Some(params_node) = node.child_by_field_name("parameters") {
        let mut cursor = params_node.walk();
        for child in params_node.children(&mut cursor) {
            match child.kind() {
                "identifier" => {
                    // Simple parameter: x
                    let name = child.utf8_text(source).unwrap_or("unknown").to_string();
                    params.push(Parameter {
                        name,
                        type_annotation: None,
                        default_value: None,
                        is_variadic: false,
                    });
                }
                "typed_parameter" => {
                    // Parameter with type: x: int
                    let name = child
                        .child_by_field_name("name")
                        .or_else(|| child.child(0))
                        .map(|n| n.utf8_text(source).unwrap_or("unknown").to_string())
                        .unwrap_or_else(|| "unknown".to_string());

                    let type_annotation = child
                        .child_by_field_name("type")
                        .map(|n| n.utf8_text(source).unwrap_or("").to_string());

                    params.push(Parameter {
                        name,
                        type_annotation,
                        default_value: None,
                        is_variadic: false,
                    });
                }
                "default_parameter" => {
                    // Parameter with default: x=1 or x: int = 1
                    let name = child
                        .child_by_field_name("name")
                        .or_else(|| child.child(0))
                        .map(|n| n.utf8_text(source).unwrap_or("unknown").to_string())
                        .unwrap_or_else(|| "unknown".to_string());

                    let type_annotation = child
                        .child_by_field_name("type")
                        .map(|n| n.utf8_text(source).unwrap_or("").to_string());

                    let default_value = child
                        .child_by_field_name("value")
                        .map(|n| n.utf8_text(source).unwrap_or("").to_string());

                    params.push(Parameter {
                        name,
                        type_annotation,
                        default_value,
                        is_variadic: false,
                    });
                }
                "typed_default_parameter" => {
                    // Parameter with type and default: x: int = 1
                    let name = child
                        .child_by_field_name("name")
                        .or_else(|| child.child(0))
                        .map(|n| n.utf8_text(source).unwrap_or("unknown").to_string())
                        .unwrap_or_else(|| "unknown".to_string());

                    let type_annotation = child
                        .child_by_field_name("type")
                        .map(|n| n.utf8_text(source).unwrap_or("").to_string());

                    let default_value = child
                        .child_by_field_name("value")
                        .map(|n| n.utf8_text(source).unwrap_or("").to_string());

                    params.push(Parameter {
                        name,
                        type_annotation,
                        default_value,
                        is_variadic: false,
                    });
                }
                "list_splat_pattern" | "dictionary_splat_pattern" => {
                    // *args or **kwargs
                    let name = child
                        .child(1)
                        .map(|n| n.utf8_text(source).unwrap_or("unknown").to_string())
                        .unwrap_or_else(|| "args".to_string());

                    params.push(Parameter {
                        name,
                        type_annotation: None,
                        default_value: None,
                        is_variadic: true,
                    });
                }
                _ => {}
            }
        }
    }

    params
}

/// Result of extracting a class definition — may produce a class or trait entity
struct ClassExtraction {
    class: Option<ClassEntity>,
    trait_entity: Option<TraitEntity>,
    methods: Vec<FunctionEntity>,
    calls: Vec<CallRelation>,
    inheritance: Vec<InheritanceRelation>,
}

/// Known Python enum base classes
const ENUM_BASES: &[&str] = &["Enum", "IntEnum", "Flag", "IntFlag", "StrEnum", "auto"];

/// Known Python abstract base classes / protocols
const ABC_BASES: &[&str] = &["ABC", "ABCMeta", "Protocol"];

/// Extract a class entity with its methods
fn extract_class(source: &[u8], node: Node, config: &ParserConfig) -> Option<ClassExtraction> {
    let name = node
        .child_by_field_name("name")
        .map(|n| n.utf8_text(source).unwrap_or("Class").to_string())?;

    let line_start = node.start_position().row + 1;
    let line_end = semantic_end_position(node).row + 1;

    // Extract base classes
    let mut inheritance = Vec::new();
    let mut base_class_names = Vec::new();
    if let Some(bases) = node.child_by_field_name("superclasses") {
        let mut cursor = bases.walk();
        for child in bases.children(&mut cursor) {
            if let Some(base_name) = extract_base_class_name(source, child) {
                base_class_names.push(base_name.clone());
                inheritance.push(InheritanceRelation::new(&name, base_name));
            }
        }
    }

    // Detect enum and ABC/Protocol patterns from base classes
    let is_enum = base_class_names
        .iter()
        .any(|b| ENUM_BASES.iter().any(|e| b.ends_with(e)));
    let is_abc = base_class_names
        .iter()
        .any(|b| ABC_BASES.iter().any(|a| b.ends_with(a)));

    // Extract docstring
    let doc_comment = node
        .child_by_field_name("body")
        .and_then(|body| extract_docstring(source, body));

    // Determine visibility from name prefix
    let visibility = python_visibility(&name);

    // Extract methods and calls
    let mut methods = Vec::new();
    let mut calls = Vec::new();

    if let Some(body) = node.child_by_field_name("body") {
        let mut cursor = body.walk();
        for child in body.children(&mut cursor) {
            match child.kind() {
                "function_definition" => {
                    if let Some(method) = extract_function(source, child, config, Some(&name)) {
                        let method_qualified_name = format!("{}.{}", name, method.name);
                        let method_calls = extract_calls_from_node(
                            source,
                            child,
                            &method_qualified_name,
                            method.line_start,
                        );
                        calls.extend(method_calls);
                        methods.push(method);
                    }
                }
                "decorated_definition" => {
                    if let Some(definition) = find_definition_in_decorated(child) {
                        if definition.kind() == "function_definition" {
                            if let Some(method) =
                                extract_function(source, definition, config, Some(&name))
                            {
                                let method_qualified_name = format!("{}.{}", name, method.name);
                                let method_calls = extract_calls_from_node(
                                    source,
                                    definition,
                                    &method_qualified_name,
                                    method.line_start,
                                );
                                calls.extend(method_calls);
                                methods.push(method);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // If this is an ABC or Protocol, create a TraitEntity instead
    if is_abc {
        let required_methods: Vec<FunctionEntity> = methods
            .iter()
            .filter(|m| m.attributes.iter().any(|a| a.contains("abstractmethod")))
            .cloned()
            .map(|mut m| {
                m.is_abstract = true;
                m
            })
            .collect();

        let parent_traits: Vec<String> = base_class_names
            .into_iter()
            .filter(|b| !ABC_BASES.iter().any(|a| b.ends_with(a)))
            .collect();

        let trait_entity = TraitEntity {
            name,
            visibility,
            line_start,
            line_end,
            required_methods,
            parent_traits,
            doc_comment,
            // the class decorators
            attributes: node
                .parent()
                .filter(|p| p.kind() == "decorated_definition")
                .map(|p| extract_decorators(source, p))
                .unwrap_or_default(),
        };

        return Some(ClassExtraction {
            class: None,
            trait_entity: Some(trait_entity),
            methods,
            calls,
            inheritance,
        });
    }

    let mut class = ClassEntity::new(&name, line_start, line_end);
    class.doc_comment = doc_comment;
    class.methods = methods.clone();
    class.visibility = visibility;
    class.body_prefix = node
        .child_by_field_name("body")
        .and_then(|b| b.utf8_text(source).ok())
        .filter(|t| !t.is_empty())
        .map(|t| truncate_body_prefix(t))
        .map(|t| t.to_string());

    if is_enum {
        class.attributes = vec!["enum".to_string()];
    }
    // the class decorators (`@dataclass`, repository decorators)
    if let Some(parent) = node.parent().filter(|p| p.kind() == "decorated_definition") {
        class.attributes.extend(extract_decorators(source, parent));
    }

    Some(ClassExtraction {
        class: Some(class),
        trait_entity: None,
        methods,
        calls,
        inheritance,
    })
}

/// Determine Python visibility from name prefix conventions
fn python_visibility(name: &str) -> String {
    let is_dunder = name.starts_with("__") && name.ends_with("__") && name.len() > 4;
    if is_dunder {
        // Dunder methods (__init__, __str__, etc.) are public API
        "public".to_string()
    } else if name.starts_with("__") {
        // Name-mangled: __private
        "private".to_string()
    } else if name.starts_with('_') {
        // Convention: _protected
        "protected".to_string()
    } else {
        "public".to_string()
    }
}

/// Extract base class name from an argument node
fn extract_base_class_name(source: &[u8], node: Node) -> Option<String> {
    match node.kind() {
        "identifier" => Some(node.utf8_text(source).unwrap_or("").to_string()),
        "attribute" => {
            // Handle module.ClassName
            Some(node.utf8_text(source).unwrap_or("").to_string())
        }
        _ => None,
    }
}

/// Extract calls from a node (function body, class body, etc.)
fn extract_calls_from_node(
    source: &[u8],
    node: Node,
    caller_name: &str,
    line_offset: usize,
) -> Vec<CallRelation> {
    let mut calls = Vec::new();
    extract_calls_recursive(source, node, caller_name, line_offset, &mut calls);
    calls
}

fn extract_calls_recursive(
    source: &[u8],
    node: Node,
    caller_name: &str,
    _line_offset: usize,
    calls: &mut Vec<CallRelation>,
) {
    if matches!(
        node.kind(),
        "function_definition" | "class_definition"
    ) {
        // nested declaration headers belong to the enclosing function,
        // while the nested body has its own independently extracted owner.
        let body = node.child_by_field_name("body");
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if Some(child) != body {
                extract_calls_recursive(source, child, caller_name, _line_offset, calls);
            }
        }
        return;
    }
    if node.kind() == "call" {
        if let Some(func_node) = node.child_by_field_name("function") {
            // `[*g.c.values()]` is the call of `g.c.values`, after the star
            let (callee_name, call_line, effective) = match crate::correctness::effective_callee(func_node, source) {
                Some((callee, start, first)) => (
                    callee,
                    start.row + 1,
                    if func_node.kind() == "list_splat" { first } else { func_node },
                ),
                None => (extract_callee_name(source, func_node), node.start_position().row + 1, func_node),
            };
            if !callee_name.is_empty() {
                let mut call = CallRelation::new(caller_name, &callee_name, call_line);
                call.is_direct = matches!(effective.kind(), "identifier" | "attribute");
                calls.push(call);
            }
        }
    }

    // `@name` / `@a.b` without arguments calls the decorator (same site as the AST evidence)
    if let Some(expression) = crate::correctness::bare_decorator(node) {
        let callee = expression.utf8_text(source).unwrap_or("").to_string();
        if !callee.is_empty() {
            calls.push(CallRelation::new(caller_name, &callee, expression.start_position().row + 1));
        }
    }

    // `type(self)` starting a mis-read type alias statement
    if let Some(keyword) = crate::correctness::type_keyword(node) {
        calls.push(CallRelation::new(caller_name, "type", keyword.start_position().row + 1));
    }

    // Recurse into children
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        // This walk is confined to a function/method body. Local assignment
        // annotations are not evaluated; RHS and non-simple targets still are.
        if node.kind() == "assignment" && Some(child) == node.child_by_field_name("type") {
            continue;
        }
        extract_calls_recursive(source, child, caller_name, _line_offset, calls);
    }
}

/// Extract the callee name from a call's function node
fn extract_callee_name(source: &[u8], node: Node) -> String {
    // dynamic callees still have a physical source site.
    // Resolution remains conservative through CallRelation::is_direct.
    node.utf8_text(source).unwrap_or("").to_string()
}

/// Extract import statement
fn extract_import(source: &[u8], node: Node, importer: &str) -> Vec<ImportRelation> {
    let mut imports = Vec::new();
    let mut cursor = node.walk();

    for child in node.children(&mut cursor) {
        if child.kind() == "dotted_name" || child.kind() == "aliased_import" {
            let module_name = if child.kind() == "aliased_import" {
                child
                    .child_by_field_name("name")
                    .map(|n| n.utf8_text(source).unwrap_or("").to_string())
            } else {
                Some(child.utf8_text(source).unwrap_or("").to_string())
            };

            let alias = if child.kind() == "aliased_import" {
                child
                    .child_by_field_name("alias")
                    .map(|n| n.utf8_text(source).unwrap_or("").to_string())
            } else {
                None
            };

            if let Some(module) = module_name {
                let mut import_rel = ImportRelation::new(importer, &module);
                if let Some(a) = alias {
                    import_rel = import_rel.with_alias(&a);
                }
                imports.push(import_rel);
            }
        }
    }

    imports
}

/// Extract from import statement
fn extract_import_from(source: &[u8], node: Node, importer: &str) -> Vec<ImportRelation> {
    let from_module = if node.kind() == "future_import_statement" {
        "__future__".to_string()
    } else {
        node.child_by_field_name("module_name")
            .map(|n| n.utf8_text(source).unwrap_or(".").to_string())
            .unwrap_or_else(|| ".".to_string())
    };

    let mut symbols = Vec::new();
    let mut is_wildcard = false;

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "wildcard_import" => {
                is_wildcard = true;
            }
            "dotted_name" | "identifier" => {
                // Skip the module name part
                if child.start_byte()
                    > node
                        .child_by_field_name("module_name")
                        .map_or(0, |n| n.end_byte())
                {
                    symbols.push(child.utf8_text(source).unwrap_or("").to_string());
                }
            }
            "aliased_import" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    symbols.push(name_node.utf8_text(source).unwrap_or("").to_string());
                }
            }
            _ => {}
        }
    }

    if is_wildcard {
        vec![ImportRelation::new(importer, &from_module).wildcard()]
    } else if !symbols.is_empty() {
        vec![ImportRelation::new(importer, &from_module).with_symbols(symbols)]
    } else {
        vec![ImportRelation::new(importer, &from_module)]
    }
}

/// Calculate complexity metrics from a function body node
fn calculate_complexity_from_node(source: &[u8], node: Node) -> ComplexityMetrics {
    let mut builder = ComplexityBuilder::new();
    calculate_complexity_recursive(source, node, &mut builder);
    builder.build()
}

fn calculate_complexity_recursive(source: &[u8], node: Node, builder: &mut ComplexityBuilder) {
    match node.kind() {
        "if_statement" => {
            builder.add_branch();
            builder.enter_scope();

            // Process if body
            if let Some(body) = node.child_by_field_name("consequence") {
                calculate_complexity_recursive(source, body, builder);
            }

            builder.exit_scope();

            // Process elif/else
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                match child.kind() {
                    "elif_clause" => {
                        builder.add_branch();
                        builder.enter_scope();
                        if let Some(body) = child.child_by_field_name("consequence") {
                            calculate_complexity_recursive(source, body, builder);
                        }
                        builder.exit_scope();
                    }
                    "else_clause" => {
                        builder.add_branch();
                        builder.enter_scope();
                        if let Some(body) = child.child_by_field_name("body") {
                            calculate_complexity_recursive(source, body, builder);
                        }
                        builder.exit_scope();
                    }
                    _ => {}
                }
            }

            // Check for logical operators in condition
            if let Some(condition) = node.child_by_field_name("condition") {
                count_logical_operators(source, condition, builder);
            }
        }
        "while_statement" => {
            builder.add_loop();
            builder.enter_scope();

            if let Some(body) = node.child_by_field_name("body") {
                calculate_complexity_recursive(source, body, builder);
            }

            builder.exit_scope();

            // Check condition for logical operators
            if let Some(condition) = node.child_by_field_name("condition") {
                count_logical_operators(source, condition, builder);
            }
        }
        "for_statement" => {
            builder.add_loop();
            builder.enter_scope();

            if let Some(body) = node.child_by_field_name("body") {
                calculate_complexity_recursive(source, body, builder);
            }

            builder.exit_scope();
        }
        "with_statement" => {
            builder.enter_scope();

            if let Some(body) = node.child_by_field_name("body") {
                calculate_complexity_recursive(source, body, builder);
            }

            builder.exit_scope();
        }
        "try_statement" => {
            builder.enter_scope();

            if let Some(body) = node.child_by_field_name("body") {
                calculate_complexity_recursive(source, body, builder);
            }

            builder.exit_scope();

            // Count exception handlers
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "except_clause" {
                    builder.add_exception_handler();
                    builder.enter_scope();
                    let mut except_cursor = child.walk();
                    for except_child in child.children(&mut except_cursor) {
                        if except_child.kind() == "block" {
                            calculate_complexity_recursive(source, except_child, builder);
                        }
                    }
                    builder.exit_scope();
                } else if child.kind() == "finally_clause" {
                    builder.enter_scope();
                    let mut finally_cursor = child.walk();
                    for finally_child in child.children(&mut finally_cursor) {
                        if finally_child.kind() == "block" {
                            calculate_complexity_recursive(source, finally_child, builder);
                        }
                    }
                    builder.exit_scope();
                }
            }
        }
        "match_statement" => {
            // Each match case adds a branch
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "case_clause" {
                    builder.add_branch();
                    builder.enter_scope();
                    if let Some(body) = child.child_by_field_name("consequence") {
                        calculate_complexity_recursive(source, body, builder);
                    }
                    builder.exit_scope();
                }
            }
        }
        "boolean_operator" => {
            // 'and' or 'or' operators
            builder.add_logical_operator();
        }
        "conditional_expression" => {
            // Ternary: a if condition else b
            builder.add_branch();
        }
        "list_comprehension"
        | "set_comprehension"
        | "dictionary_comprehension"
        | "generator_expression" => {
            // Comprehensions with conditions
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "for_in_clause" {
                    builder.add_loop();
                }
                if child.kind() == "if_clause" {
                    builder.add_branch();
                }
            }
        }
        _ => {}
    }

    // Recurse into children (except for already handled cases)
    if !matches!(
        node.kind(),
        "if_statement" | "while_statement" | "for_statement" | "try_statement" | "match_statement"
    ) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            calculate_complexity_recursive(source, child, builder);
        }
    }
}

fn count_logical_operators(_source: &[u8], node: Node, builder: &mut ComplexityBuilder) {
    if node.kind() == "boolean_operator" {
        builder.add_logical_operator();
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        count_logical_operators(_source, child, builder);
    }
}

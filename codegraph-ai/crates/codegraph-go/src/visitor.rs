// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Records declarations with their owner as module attributes
//   through a new declaration attribute constant.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST visitor for extracting Go entities

use codegraph_parser_api::{
    CallRelation, ClassEntity, ComplexityBuilder, ComplexityMetrics, FunctionEntity,
    ImportRelation, Parameter, TraitEntity, TypeReference, BODY_PREFIX_MAX_CHARS,
    truncate_body_prefix,
};
use tree_sitter::Node;

/// Built-in Go primitive types — not recorded as type references
const GO_PRIMITIVES: &[&str] = &[
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "float32",
    "float64",
    "complex64",
    "complex128",
    "bool",
    "byte",
    "rune",
    "string",
    "error",
    "any",
];

/// module attribute prefix of a declaration without its own node so far (defined type or alias
/// that is not a struct/interface, method of an `interface`), as JSON. Searchable, never a resolution target.
pub(crate) const DECLARATION_ATTRIBUTE: &str = "codegraph_declaration=";

pub struct GoVisitor<'a> {
    pub source: &'a [u8],
    pub functions: Vec<FunctionEntity>,
    pub structs: Vec<ClassEntity>,
    pub interfaces: Vec<TraitEntity>,
    pub imports: Vec<ImportRelation>,
    pub calls: Vec<CallRelation>,
    pub type_references: Vec<TypeReference>,
    /// JSON of type aliases, defined types and interface method signatures
    pub declarations: Vec<String>,
    current_function: Option<String>,
}

impl<'a> GoVisitor<'a> {
    pub fn new(source: &'a [u8]) -> Self {
        Self {
            source,
            functions: Vec::new(),
            structs: Vec::new(),
            interfaces: Vec::new(),
            imports: Vec::new(),
            calls: Vec::new(),
            type_references: Vec::new(),
            declarations: Vec::new(),
            current_function: None,
        }
    }

    fn node_text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    pub fn visit_node(&mut self, node: Node) {
        match node.kind() {
            "function_declaration" => {
                self.visit_function(node);
                // Don't recurse — visit_function handles body for call extraction
                return;
            }
            "method_declaration" => {
                self.visit_method(node);
                // Don't recurse — visit_method handles body for call extraction
                return;
            }
            "type_declaration" => self.visit_type_declaration(node),
            "import_declaration" => self.visit_import(node),
            "call_expression" => self.visit_call_expression(node),
            _ => {}
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit_node(child);
        }
    }

    fn visit_function(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "anonymous".to_string());

        let previous_function = self.current_function.clone();
        self.current_function = Some(name.clone());

        let complexity = node
            .child_by_field_name("body")
            .map(|body| self.calculate_complexity(body));

        // In Go, exported names start with uppercase
        let visibility = if name.starts_with(|c: char| c.is_uppercase()) {
            "public"
        } else {
            "private"
        };

        let parameters = self.extract_parameters(node);
        let return_type = self.extract_return_type(node);
        let is_test = name.starts_with("Test") || name.starts_with("Benchmark");

        self.extract_type_refs_from_signature(&name, node);

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| {
                truncate_body_prefix(t)
            })
            .map(|t| t.to_string());

        let func = FunctionEntity {
            name,
            signature: self
                .node_text(node)
                .lines()
                .next()
                .unwrap_or("")
                .to_string(),
            visibility: visibility.to_string(),
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_async: false,
            is_test,
            is_static: false,
            is_abstract: false,
            parameters,
            return_type,
            doc_comment: None,
            attributes: Vec::new(),
            parent_class: None,
            complexity,
            body_prefix,
        };
        self.functions.push(func);

        if let Some(body) = node.child_by_field_name("body") {
            self.visit_body_for_calls(body);
        }

        self.current_function = previous_function;
    }

    fn visit_method(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "method".to_string());

        let previous_function = self.current_function.clone();
        self.current_function = Some(name.clone());

        let complexity = node
            .child_by_field_name("body")
            .map(|body| self.calculate_complexity(body));

        // Extract receiver type for parent_class
        let parent_class = node.child_by_field_name("receiver").and_then(|recv| {
            // receiver is a parameter_list containing a parameter_declaration
            let mut cursor = recv.walk();
            for child in recv.children(&mut cursor) {
                if child.kind() == "parameter_declaration" {
                    // The type is the last meaningful child (may be pointer_type or type_identifier)
                    if let Some(type_node) = child.child_by_field_name("type") {
                        let text = self.node_text(type_node);
                        return Some(text.trim_start_matches('*').to_string());
                    }
                }
            }
            None
        });

        let visibility = if name.starts_with(|c: char| c.is_uppercase()) {
            "public"
        } else {
            "private"
        };

        let parameters = self.extract_parameters(node);
        let return_type = self.extract_return_type(node);

        self.extract_type_refs_from_signature(&name, node);

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| {
                truncate_body_prefix(t)
            })
            .map(|t| t.to_string());

        let func = FunctionEntity {
            name,
            signature: self
                .node_text(node)
                .lines()
                .next()
                .unwrap_or("")
                .to_string(),
            visibility: visibility.to_string(),
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_async: false,
            is_test: false,
            is_static: false,
            is_abstract: false,
            parameters,
            return_type,
            doc_comment: None,
            attributes: Vec::new(),
            parent_class,
            complexity,
            body_prefix,
        };
        self.functions.push(func);

        if let Some(body) = node.child_by_field_name("body") {
            self.visit_body_for_calls(body);
        }

        self.current_function = previous_function;
    }

    /// Extract parameters from a function/method declaration
    fn extract_parameters(&self, node: Node) -> Vec<Parameter> {
        let mut params = Vec::new();

        if let Some(params_node) = node.child_by_field_name("parameters") {
            let mut cursor = params_node.walk();
            for child in params_node.children(&mut cursor) {
                match child.kind() {
                    "parameter_declaration" => {
                        let type_annotation =
                            child.child_by_field_name("type").map(|n| self.node_text(n));

                        // A parameter_declaration can have multiple names (a, b int)
                        let mut names = Vec::new();
                        let mut inner_cursor = child.walk();
                        for inner in child.children(&mut inner_cursor) {
                            if inner.kind() == "identifier" {
                                names.push(self.node_text(inner));
                            }
                        }

                        if names.is_empty() {
                            // Unnamed parameter (just a type)
                            params.push(Parameter {
                                name: String::new(),
                                type_annotation: type_annotation.clone(),
                                default_value: None,
                                is_variadic: false,
                            });
                        } else {
                            for param_name in names {
                                params.push(Parameter {
                                    name: param_name,
                                    type_annotation: type_annotation.clone(),
                                    default_value: None,
                                    is_variadic: false,
                                });
                            }
                        }
                    }
                    "variadic_parameter_declaration" => {
                        // Go variadic: nums ...int
                        let mut param_name = String::new();
                        let mut type_annotation = None;

                        let mut inner_cursor = child.walk();
                        for inner in child.children(&mut inner_cursor) {
                            if inner.kind() == "identifier" {
                                param_name = self.node_text(inner);
                            }
                        }
                        // The type is the child after "..."
                        if let Some(type_node) = child.child_by_field_name("type") {
                            type_annotation = Some(self.node_text(type_node));
                        }

                        params.push(Parameter {
                            name: param_name,
                            type_annotation,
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

    /// Extract return type from a function/method declaration
    fn extract_return_type(&self, node: Node) -> Option<String> {
        node.child_by_field_name("result").map(|n| {
            let text = self.node_text(n);
            // Clean up parenthesized multiple returns: (int, error) stays as-is
            text.trim().to_string()
        })
    }

    fn calculate_complexity(&self, body: Node) -> ComplexityMetrics {
        let mut builder = ComplexityBuilder::new();
        self.visit_for_complexity(body, &mut builder);
        builder.build()
    }

    fn visit_for_complexity(&self, node: Node, builder: &mut ComplexityBuilder) {
        match node.kind() {
            "if_statement" => {
                builder.add_branch();
                builder.enter_scope();
                // Count an `else` branch if this if_statement has one.
                // tree-sitter-go has no `else_clause` wrapper: the else branch
                // appears as a bare `else` keyword token followed by a sibling block.
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if child.kind() == "else" {
                        builder.add_branch();
                    }
                }
            }
            "for_statement" => {
                // Go only has `for` — covers for, while-style, and range loops
                builder.add_loop();
                builder.enter_scope();
            }
            "expression_switch_statement" | "type_switch_statement" => {
                builder.enter_scope();
            }
            "expression_case" | "default_case" | "type_case" => {
                builder.add_branch();
            }
            "select_statement" => {
                builder.enter_scope();
            }
            "communication_case" => {
                // select { case <-ch: ... }
                builder.add_branch();
            }
            "defer_statement" => {
                // Go uses defer/recover instead of try/catch
                builder.add_exception_handler();
            }
            "binary_expression" => {
                if let Some(op) = node.child_by_field_name("operator") {
                    let op_text = self.node_text(op);
                    if op_text == "&&" || op_text == "||" {
                        builder.add_logical_operator();
                    }
                }
            }
            _ => {}
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit_for_complexity(child, builder);
        }

        // Exit scope after visiting children
        match node.kind() {
            "if_statement"
            | "for_statement"
            | "expression_switch_statement"
            | "type_switch_statement"
            | "select_statement" => {
                builder.exit_scope();
            }
            _ => {}
        }
    }

    /// Visit a call expression and record the caller→callee relationship
    fn visit_call_expression(&mut self, node: Node) {
        let caller = match &self.current_function {
            Some(name) => name.clone(),
            None => return,
        };

        let callee = self.extract_callee_name(node);
        if callee.is_empty() {
            return;
        }

        self.calls.push(CallRelation::new(
            caller,
            callee,
            node.start_position().row + 1,
        ));
    }

    /// Extract the callee function name from a call expression node
    fn extract_callee_name(&self, node: Node) -> String {
        if let Some(func_node) = node.child_by_field_name("function") {
            match func_node.kind() {
                "identifier" => self.node_text(func_node),
                "selector_expression" => {
                    // e.g., fmt.Println, obj.Method
                    if let Some(field) = func_node.child_by_field_name("field") {
                        self.node_text(field)
                    } else {
                        self.node_text(func_node)
                    }
                }
                _ => self.node_text(func_node),
            }
        } else {
            String::new()
        }
    }

    /// Recursively visit a node's children looking for call expressions
    fn visit_body_for_calls(&mut self, node: Node) {
        if node.kind() == "type_declaration" {
            self.visit_type_declaration(node);
        }
        if node.kind() == "call_expression" {
            self.visit_call_expression(node);
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit_body_for_calls(child);
        }
    }

    /// Extract type references from function/method parameter types and return type.
    fn extract_type_refs_from_signature(&mut self, referrer: &str, node: Node) {
        let line = node.start_position().row + 1;

        if let Some(params_node) = node.child_by_field_name("parameters") {
            let mut cursor = params_node.walk();
            for child in params_node.children(&mut cursor) {
                match child.kind() {
                    "parameter_declaration" | "variadic_parameter_declaration" => {
                        if let Some(type_node) = child.child_by_field_name("type") {
                            for type_name in self.collect_type_identifiers(type_node) {
                                self.type_references.push(TypeReference::new(
                                    referrer.to_string(),
                                    type_name,
                                    line,
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        if let Some(result_node) = node.child_by_field_name("result") {
            for type_name in self.collect_type_identifiers(result_node) {
                self.type_references.push(TypeReference::new(
                    referrer.to_string(),
                    type_name,
                    line,
                ));
            }
        }
    }

    /// Recursively collect user-defined type identifiers from a type AST node.
    /// Skips built-in primitive types.
    fn collect_type_identifiers(&self, node: Node) -> Vec<String> {
        let mut result = Vec::new();
        self.collect_type_identifiers_recursive(node, &mut result);
        result
    }

    fn collect_type_identifiers_recursive(&self, node: Node, out: &mut Vec<String>) {
        match node.kind() {
            "type_identifier" => {
                let name = self.node_text(node);
                if !GO_PRIMITIVES.contains(&name.as_str()) {
                    out.push(name);
                }
            }
            "qualified_type" => {
                // A package-qualified type is not a same-file type with that basename.
                out.push(self.node_text(node));
            }
            _ => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.collect_type_identifiers_recursive(child, out);
                }
            }
        }
    }

    fn visit_type_declaration(&mut self, node: Node) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "type_spec" {
                let name = child
                    .child_by_field_name("name")
                    .map(|n| self.node_text(n))
                    .unwrap_or_else(|| "Type".to_string());
                let type_node = child.child_by_field_name("type");

                if let Some(type_node) = type_node {
                    match type_node.kind() {
                        "struct_type" => {
                            let body_prefix = type_node
                                .utf8_text(self.source)
                                .ok()
                                .filter(|t| !t.is_empty())
                                .map(|t| {
                                    truncate_body_prefix(t)
                                })
                                .map(|t| t.to_string());

                            let struct_entity = ClassEntity {
                                name,
                                visibility: "public".to_string(),
                                line_start: child.start_position().row + 1,
                                line_end: child.end_position().row + 1,
                                is_abstract: false,
                                is_interface: false,
                                base_classes: Vec::new(),
                                implemented_traits: Vec::new(),
                                methods: Vec::new(),
                                fields: Vec::new(),
                                doc_comment: None,
                                attributes: Vec::new(),
                                type_parameters: Vec::new(),
                                body_prefix,
                            };
                            self.structs.push(struct_entity);
                        }
                        "interface_type" => {
                            // the methods of an interface are bodyless declarations of the interface
                            let mut methods = type_node.walk();
                            for element in type_node.named_children(&mut methods) {
                                if matches!(element.kind(), "method_elem" | "method_spec") {
                                    self.record_declaration(element, "interface_method", Some((&name, child)));
                                }
                            }
                            let interface_entity = TraitEntity {
                                name,
                                visibility: "public".to_string(),
                                line_start: child.start_position().row + 1,
                                line_end: child.end_position().row + 1,
                                required_methods: Vec::new(),
                                parent_traits: Vec::new(),
                                doc_comment: None,
                                attributes: Vec::new(),
                            };
                            self.interfaces.push(interface_entity);
                        }
                        // a defined type (`type Named int`, `type F func()`) is a type of its own
                        _ => self.record_declaration(child, "defined_type", None),
                    }
                }
            } else if child.kind() == "type_alias" {
                // `type Alias = int`
                self.record_declaration(child, "type_alias", None);
            }
        }
    }

    /// a type alias, a defined type or a method of an interface (`owner` = the interface name and
    /// its `type_spec`). Recorded apart from every name map: the mapper adds it after in-file resolution.
    fn record_declaration(&mut self, node: Node, kind: &str, owner: Option<(&str, Node)>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.node_text(name);
        let signature = self.node_text(node).lines().next().unwrap_or("").trim().to_string();
        self.declarations.push(
            serde_json::json!({
                "kind": kind,
                "name": name,
                "owner": owner.map(|(o, _)| o.to_owned()),
                "ownerLine": owner.map(|(_, n)| n.start_position().row + 1),
                "lineStart": node.start_position().row + 1,
                "lineEnd": node.end_position().row + 1,
                "signature": signature,
                "visibility": if name.starts_with(|c: char| c.is_uppercase()) { "public" } else { "private" },
            })
            .to_string(),
        );
    }

    fn visit_import(&mut self, node: Node) {
        // Check if this is an import block or single import
        let mut cursor = node.walk();
        let mut found_specs = false;

        for child in node.children(&mut cursor) {
            match child.kind() {
                "import_spec_list" => {
                    // Import block: import ( ... )
                    found_specs = true;
                    let mut spec_cursor = child.walk();
                    for spec in child.children(&mut spec_cursor) {
                        if spec.kind() == "import_spec" {
                            self.extract_import_spec(spec);
                        }
                    }
                }
                "import_spec" => {
                    // Single import: import "fmt" or import f "fmt"
                    found_specs = true;
                    self.extract_import_spec(child);
                }
                _ => {}
            }
        }

        // Fallback for unexpected format
        if !found_specs {
            let import_text = self.node_text(node);
            let import = ImportRelation {
                importer: "current_package".to_string(),
                imported: import_text,
                symbols: Vec::new(),
                is_wildcard: false,
                alias: None,
            };
            self.imports.push(import);
        }
    }

    fn extract_import_spec(&mut self, node: Node) {
        let mut alias = None;
        let mut is_wildcard = false;
        let mut path = String::new();

        // Extract path and optional name (alias)
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            let kind = child.kind();
            let text = self.node_text(child);

            match kind {
                "interpreted_string_literal" => {
                    // This is the import path
                    // Remove quotes
                    path = text.trim_matches('"').to_string();
                }
                "package_identifier" | "identifier" | "dot" | "." => {
                    // This is the alias/name or special marker
                    if text == "." {
                        is_wildcard = true;
                    } else if text != "_" {
                        alias = Some(text);
                    }
                    // If it's "_", we ignore it (blank identifier)
                }
                _ => {
                    // Check text content for special cases
                    if text == "." {
                        is_wildcard = true;
                    } else if text != "_"
                        && !text.trim().is_empty()
                        && kind != "("
                        && kind != ")"
                        && kind != "\""
                    {
                        // Might be an unrecognized alias format
                        if !path.is_empty() {
                            // Only set alias if we haven't found the path yet would mean this comes before
                            // Actually in Go, alias comes before path
                        }
                    }
                }
            }
        }

        let import = ImportRelation {
            importer: "current_package".to_string(),
            imported: path,
            symbols: Vec::new(), // Go doesn't have named imports like TypeScript
            is_wildcard,
            alias,
        };
        self.imports.push(import);
    }
}

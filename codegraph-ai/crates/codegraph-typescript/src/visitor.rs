// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Records declaration signatures, decorator uses, class heritage
//   and aliased named imports; detects shadowed imports and callees; handles local arrow functions, type aliases and
//   module variables; extends tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST visitor for extracting TypeScript/JavaScript entities

use codegraph_parser_api::{
    truncate_body_prefix, CallRelation, ClassEntity, ComplexityBuilder, ComplexityMetrics, Field,
    FunctionEntity, ImplementationRelation, ImportRelation, InheritanceRelation, Parameter,
    TraitEntity, TypeReference,
};
use tree_sitter::Node;

/// Visitor that extracts entities and relationships from TypeScript/JavaScript AST
pub struct TypeScriptVisitor<'a> {
    pub source: &'a [u8],
    pub functions: Vec<FunctionEntity>,
    pub classes: Vec<ClassEntity>,
    pub interfaces: Vec<TraitEntity>,
    pub imports: Vec<ImportRelation>,
    pub calls: Vec<CallRelation>,
    pub implementations: Vec<ImplementationRelation>,
    pub inheritance: Vec<InheritanceRelation>,
    pub type_references: Vec<TypeReference>,
    current_class: Option<String>,
    current_function: Option<String>,
    current_function_index: Option<usize>,
    pub evidence: crate::evidence::Evidence,
}

impl<'a> TypeScriptVisitor<'a> {
    pub fn new(source: &'a [u8]) -> Self {
        Self {
            source,
            functions: Vec::new(),
            classes: Vec::new(),
            interfaces: Vec::new(),
            imports: Vec::new(),
            calls: Vec::new(),
            implementations: Vec::new(),
            inheritance: Vec::new(),
            type_references: Vec::new(),
            current_class: None,
            current_function: None,
            current_function_index: None,
            evidence: crate::evidence::Evidence::default(),
        }
    }

    fn declaration_signature(&self, node: Node) -> String {
        let end = node
            .child_by_field_name("body")
            .map(|body| body.start_byte())
            .unwrap_or(node.end_byte());
        std::str::from_utf8(
            &self.source[crate::evidence::SourceRange::declaration(node).start..end],
        )
        .unwrap_or("")
        .trim_end()
        .to_string()
    }

    /// Get text for a node
    fn node_text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    /// Extract decorators from a node. Checks:
    /// 1. `decorator` child nodes (TypeScript class methods)
    /// 2. Previous siblings that are `decorator` nodes
    fn extract_decorators(&self, node: Node) -> Vec<String> {
        let mut decorators = Vec::new();

        // Check child nodes (decorators inside the method definition node)
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "decorator" {
                decorators.push(self.node_text(child).trim_start_matches('@').to_string());
            }
        }

        // Check previous siblings (decorators before the method in class body)
        let mut prev = node.prev_sibling();
        while let Some(sibling) = prev {
            if sibling.kind() == "decorator" {
                decorators.push(self.node_text(sibling).trim_start_matches('@').to_string());
            } else if sibling.kind() != "comment" {
                break; // Stop at non-decorator, non-comment nodes
            }
            prev = sibling.prev_sibling();
        }

        decorators
    }

    /// the decorators of a class and of its fields.
    fn class_decorator_uses(&self, node: Node) -> Vec<(String, String)> {
        let mut uses: Vec<(String, String)> = Vec::new();
        // `@D export class C {}`: the decorators belong to the export statement
        if let Some(export) = node.parent().filter(|p| p.kind() == "export_statement") {
            let mut c = export.walk();
            for child in export.children(&mut c) {
                if child.kind() == "decorator" {
                    uses.push(("type".to_owned(), self.node_text(child)));
                }
            }
        }
        uses.extend(self.extract_decorators(node).into_iter().map(|d| ("type".to_owned(), format!("@{d}"))));
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for member in body.named_children(&mut cursor) {
                if !matches!(member.kind(), "public_field_definition" | "field_definition") {
                    continue;
                }
                let name = member
                    .child_by_field_name("name")
                    .or_else(|| member.child_by_field_name("property"))
                    .map(|n| self.node_text(n))
                    .unwrap_or_default();
                let mut c = member.walk();
                for child in member.children(&mut c) {
                    if child.kind() == "decorator" {
                        uses.push((format!("field:{name}"), self.node_text(child)));
                    }
                }
            }
        }
        uses
    }

    /// the decorators of a function or method and of its parameters.
    fn function_decorator_uses(&self, node: Node) -> Vec<(String, String)> {
        let element = if self.current_class.is_some() { "method" } else { "function" };
        let mut uses: Vec<(String, String)> =
            self.extract_decorators(node).into_iter().map(|d| (element.to_owned(), format!("@{d}"))).collect();
        if let Some(parameters) = node.child_by_field_name("parameters") {
            let mut cursor = parameters.walk();
            for parameter in parameters.named_children(&mut cursor) {
                let name = parameter.child_by_field_name("pattern").map(|n| self.node_text(n)).unwrap_or_default();
                let mut c = parameter.walk();
                for child in parameter.children(&mut c) {
                    if child.kind() == "decorator" {
                        uses.push((format!("parameter:{name}"), self.node_text(child)));
                    }
                }
            }
        }
        uses
    }

    /// Visit a tree-sitter node
    pub fn visit_node(&mut self, node: Node) {
        match node.kind() {
            // Type-only expressions can contain call-shaped typeof/import
            // nodes. They never execute. Type references are collected by the
            // enclosing declaration/assertion visitors, not as CallRelation.
            "type_annotation"
            | "type_arguments"
            | "type_parameters"
            | "type_query"
            | "import_type" => {}
            // the alias is a symbol; its body is type-only and is not visited
            "type_alias_declaration" => self.record_type_alias(node),
            // bodyless class members (abstract methods, overload signatures) and `declare function` /
            // top-level overload signatures are symbols, never call targets
            "abstract_method_signature" | "method_signature" => self.record_class_signature(node),
            "function_signature" => self.record_function_signature(node),
            // Only match declaration nodes to avoid duplicates
            "function_declaration"
            | "function_expression"
            | "generator_function_declaration"
            | "generator_function" => {
                self.visit_function(node);
            }
            "arrow_function" => {
                self.visit_arrow_function(node);
            }
            "method_definition" => {
                self.visit_method(node);
            }
            "class_declaration" | "abstract_class_declaration" => {
                self.visit_class(node);
            }
            "class" if node.is_named() => {
                self.visit_class(node);
            }
            "interface_declaration" => {
                self.visit_interface(node);
            }
            "enum_declaration" => {
                self.visit_enum(node);
            }
            "import_statement" => {
                self.visit_import(node);
            }
            "export_statement" => {
                if let Some(source) = node.child_by_field_name("source") {
                    self.imports.push(ImportRelation {
                        importer: "current_module".to_owned(),
                        imported: self
                            .node_text(source)
                            .trim_matches(|c| c == '\'' || c == '"')
                            .to_owned(),
                        symbols: Vec::new(),
                        is_wildcard: false,
                        alias: None,
                    });
                }
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.visit_node(child);
                }
            }
            "comment" => {
                self.visit_comment(node);
            }
            "call_expression" => {
                self.visit_call_expression(node);
                // Also recurse into call expression children (e.g., nested calls)
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.visit_node(child);
                }
            }
            "new_expression" => {
                self.visit_new_expression(node);
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.visit_node(child);
                }
            }
            "as_expression" | "satisfies_expression" => {
                self.visit_type_assertion(node);
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.visit_node(child);
                }
            }
            "variable_declarator" => {
                // const x: MyType = ... — extract type annotation
                self.visit_variable_type_annotation(node);
                if self.current_function.is_none() && self.current_class.is_none() {
                    self.record_module_variable(node);
                }
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.visit_node(child);
                }
            }
            _ => {
                // Recursively visit children for unhandled node types
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.visit_node(child);
                }
            }
        }
    }

    fn visit_function(&mut self, node: Node) {
        // Extract function name
        let local_name = if matches!(node.kind(), "function_expression" | "generator_function") {
            node.parent()
                .filter(|parent| parent.kind() == "variable_declarator")
                .and_then(|parent| parent.child_by_field_name("name"))
                .map(|name| self.node_text(name))
                // `a.b = function…`, `k: function…`
                .or_else(|| crate::evidence::assigned_binding(node, self.source).map(|(name, _, _)| name))
                .unwrap_or_else(|| {
                    format!(
                        "callback@{}:{}",
                        node.start_position().row + 1,
                        node.start_position().column
                    )
                })
        } else {
            node.child_by_field_name("name")
                .map(|name| self.node_text(name))
                .unwrap_or_else(|| {
                    format!(
                        "callback@{}:{}",
                        node.start_position().row + 1,
                        node.start_position().column
                    )
                })
        };
        let name = self
            .current_function
            .as_ref()
            .map(|parent| format!("{parent}::{local_name}"))
            .unwrap_or(local_name);

        // Extract parameters
        let parameters = if let Some(params_node) = node.child_by_field_name("parameters") {
            self.extract_parameters(params_node)
        } else {
            Vec::new()
        };

        // Check if async
        let is_async = self.node_text(node).starts_with("async");

        // Calculate complexity from the function body
        let complexity = node
            .child_by_field_name("body")
            .map(|body| self.calculate_complexity(body));

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t))
            .map(|t| t.to_string());

        let attributes = self.extract_decorators(node);

        let func = FunctionEntity {
            name: name.clone(),
            signature: self.declaration_signature(node),
            visibility: "public".to_string(),
            line_start: node.start_position().row + 1,
            line_end: crate::evidence::SourceRange::declaration(node).end_line,
            is_async,
            is_test: false,
            is_static: false,
            is_abstract: false,
            parameters,
            return_type: None,
            doc_comment: None,
            attributes,
            parent_class: if self.current_function.is_none() {
                self.current_class.clone()
            } else {
                None
            },
            complexity,
            body_prefix,
        };
        let function_index = self.functions.len();
        self.evidence
            .functions
            .push(crate::evidence::FunctionEvidence::from_node(
                node,
                self.current_function_index,
                self.source,
            ));
        self.functions.push(func);
        let uses = self.function_decorator_uses(node);
        if let Some(evidence) = self.evidence.functions.last_mut() {
            evidence.annotation_uses = uses;
        }
        let previous_function_index = self.current_function_index;
        self.current_function_index = Some(function_index);

        // Extract type references from parameter and return type annotations
        self.extract_type_refs_from_function(&name, node);

        // Set current function context and visit body to extract calls
        let previous_function = self.current_function.clone();
        self.current_function = Some(name);

        if let Some(parameters) = node.child_by_field_name("parameters") {
            self.visit_node(parameters);
        }
        // Visit function body to extract call expressions
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                self.visit_node(child);
            }
        }

        self.current_function = previous_function;
        self.current_function_index = previous_function_index;
    }

    fn visit_arrow_function(&mut self, node: Node) {
        let parent_function = self.current_function.clone();
        let local_name = node
            .parent()
            .filter(|parent| parent.kind() == "variable_declarator")
            .and_then(|parent| parent.child_by_field_name("name"))
            .map(|name| self.node_text(name))
            .filter(|name| !name.is_empty())
            // `a.b = (…) => …`, `k: (…) => …`
            .or_else(|| crate::evidence::assigned_binding(node, self.source).map(|(name, _, _)| name))
            .unwrap_or_else(|| {
                format!(
                    "callback@{}:{}",
                    node.start_position().row + 1,
                    node.start_position().column
                )
            });
        let name = parent_function
            .as_ref()
            .map(|parent| format!("{parent}::{local_name}"))
            .unwrap_or(local_name);
        let node_text = self.node_text(node);
        let parameters = node
            .child_by_field_name("parameters")
            .map(|params| self.extract_parameters(params))
            .unwrap_or_default();
        let complexity = node
            .child_by_field_name("body")
            .map(|body| self.calculate_complexity(body));
        let is_async = node_text.trim_start().starts_with("async");
        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t))
            .map(|t| t.to_string());

        let func = FunctionEntity {
            name: name.clone(),
            signature: self.declaration_signature(node),
            visibility: "public".to_string(),
            line_start: node.start_position().row + 1,
            line_end: crate::evidence::SourceRange::declaration(node).end_line,
            is_async,
            is_test: false,
            is_static: false,
            is_abstract: false,
            parameters,
            return_type: None,
            doc_comment: None,
            attributes: Vec::new(),
            parent_class: if parent_function.is_none() {
                self.current_class.clone()
            } else {
                None
            },
            complexity,
            body_prefix,
        };
        let function_index = self.functions.len();
        self.evidence
            .functions
            .push(crate::evidence::FunctionEvidence::from_node(
                node,
                self.current_function_index,
                self.source,
            ));
        self.functions.push(func);
        let uses = self.function_decorator_uses(node);
        if let Some(evidence) = self.evidence.functions.last_mut() {
            evidence.annotation_uses = uses;
        }
        let previous_function_index = self.current_function_index;
        self.current_function_index = Some(function_index);

        self.current_function = Some(name);
        if let Some(parameters) = node.child_by_field_name("parameters") {
            self.visit_node(parameters);
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.visit_node(body);
        }
        self.current_function = parent_function;
        self.current_function_index = previous_function_index;
    }

    fn visit_method(&mut self, node: Node) {
        // Extract method name from property_identifier or identifier
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "method".to_string());

        // Extract parameters if available
        let parameters = if let Some(params_node) = node.child_by_field_name("parameters") {
            self.extract_parameters(params_node)
        } else {
            Vec::new()
        };

        // Check modifiers from the method signature (first line only to avoid body matches)
        let node_text = self.node_text(node);
        let first_line = node_text.lines().next().unwrap_or("");
        let is_static = first_line.contains("static ");
        let is_async = first_line.contains("async ");

        // Determine visibility from TS keywords or JS # prefix
        let visibility = if name.starts_with('#')
            || first_line.starts_with("private ")
            || first_line.contains(" private ")
        {
            "private".to_string()
        } else if first_line.starts_with("protected ") || first_line.contains(" protected ") {
            "protected".to_string()
        } else {
            "public".to_string()
        };

        // Calculate complexity from the method body
        let complexity = node
            .child_by_field_name("body")
            .map(|body| self.calculate_complexity(body));

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t))
            .map(|t| t.to_string());

        let attributes = self.extract_decorators(node);

        let func = FunctionEntity {
            name: name.clone(),
            signature: self.declaration_signature(node),
            visibility,
            line_start: node.start_position().row + 1,
            line_end: crate::evidence::SourceRange::declaration(node).end_line,
            is_async,
            is_test: false,
            is_static,
            is_abstract: false,
            parameters,
            return_type: None,
            doc_comment: None,
            attributes,
            parent_class: self.current_class.clone(),
            complexity,
            body_prefix,
        };
        let function_index = self.functions.len();
        self.evidence
            .functions
            .push(crate::evidence::FunctionEvidence::from_node(
                node,
                self.current_function_index,
                self.source,
            ));
        self.functions.push(func);
        let uses = self.function_decorator_uses(node);
        if let Some(evidence) = self.evidence.functions.last_mut() {
            evidence.annotation_uses = uses;
        }
        let previous_function_index = self.current_function_index;
        self.current_function_index = Some(function_index);

        // Extract type references from parameter and return type annotations
        self.extract_type_refs_from_function(&name, node);

        // Set current function context and visit body to extract calls
        let previous_function = self.current_function.clone();
        self.current_function = Some(name);

        // Decorators are declaration children in the compiler AST, even when
        // represented as preceding siblings in the CST. Visit exactly once.
        let mut decorators = Vec::new();
        let mut previous = node.prev_named_sibling();
        while let Some(sibling) = previous.filter(|s| matches!(s.kind(), "decorator" | "comment")) {
            if sibling.kind() == "decorator" {
                decorators.push(sibling);
            }
            previous = sibling.prev_named_sibling();
        }
        decorators.reverse();
        let mut cursor = node.walk();
        decorators.extend(
            node.named_children(&mut cursor)
                .filter(|n| n.kind() == "decorator"),
        );
        for decorator in decorators {
            self.visit_node(decorator);
        }

        if let Some(parameters) = node.child_by_field_name("parameters") {
            self.visit_node(parameters);
        }
        // Visit method body to extract call expressions
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                self.visit_node(child);
            }
        }

        self.current_function = previous_function;
        self.current_function_index = previous_function_index;
    }

    fn visit_class(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "AnonymousClass".to_string());

        // Set current class context
        let previous_class = self.current_class.clone();
        self.current_class = Some(name.clone());

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t))
            .map(|t| t.to_string());

        // `extends X<T>` / `implements I, J<T>` of this declaration.
        let (base_classes, implemented_traits) = self.class_heritage(node);
        for (order, parent) in base_classes.iter().enumerate() {
            let mut relation = InheritanceRelation::new(name.clone(), parent.clone());
            relation.order = order;
            self.inheritance.push(relation);
        }
        for interface in &implemented_traits {
            self.implementations.push(ImplementationRelation::new(name.clone(), interface.clone()));
        }

        let class = ClassEntity {
            name: name.clone(),
            visibility: "public".to_string(),
            line_start: node.start_position().row + 1,
            line_end: crate::evidence::SourceRange::declaration(node).end_line,
            is_abstract: false,
            is_interface: false,
            base_classes,
            implemented_traits,
            methods: Vec::new(),
            fields: Vec::new(),
            doc_comment: None,
            attributes: Vec::new(),
            type_parameters: Vec::new(),
            body_prefix,
        };
        self.evidence
            .classes
            .push(crate::evidence::ClassEvidence::from_node(node, self.source));
        self.classes.push(class);
        let uses = self.class_decorator_uses(node);
        if let Some(evidence) = self.evidence.classes.last_mut() {
            evidence.annotation_uses = uses;
        }

        // Visit children (methods, properties)
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "class_body" {
                let mut body_cursor = child.walk();
                for member in child.children(&mut body_cursor) {
                    if member.kind() == "decorator" {
                        let mut following = member.next_named_sibling();
                        while following.is_some_and(|n| matches!(n.kind(), "decorator" | "comment"))
                        {
                            following = following.unwrap().next_named_sibling();
                        }
                        if following.is_some_and(|n| n.kind() == "method_definition") {
                            continue;
                        }
                    }
                    self.visit_node(member);
                }
            }
        }

        // Restore previous class context
        self.current_class = previous_class;
    }

    /// the name of a supertype: `X`, `X<T>`, or `ns.X` with one identifier qualifier
    /// (resolved only when `ns` is a namespace import). Deeper paths and computed supertypes (`mixin(X)`)
    /// have none and produce no edge.
    fn supertype_name(&self, node: Node) -> Option<String> {
        let qualified = |head: Option<Node>, tail: Option<Node>, tail_kind: &str| {
            let (head, tail) = (head?, tail?);
            (head.kind() == "identifier" && tail.kind() == tail_kind)
                .then(|| format!("{}.{}", self.node_text(head), self.node_text(tail)))
        };
        match node.kind() {
            "identifier" | "type_identifier" => Some(self.node_text(node)),
            "generic_type" => self.supertype_name(node.child_by_field_name("name")?),
            "nested_type_identifier" => qualified(
                node.child_by_field_name("module"),
                node.child_by_field_name("name"),
                "type_identifier",
            ),
            "member_expression" => qualified(
                node.child_by_field_name("object"),
                node.child_by_field_name("property"),
                "property_identifier",
            ),
            _ => None,
        }
    }

    /// (`extends` bases, `implements` interfaces) of a class declaration or expression.
    fn class_heritage(&self, node: Node) -> (Vec<String>, Vec<String>) {
        let (mut bases, mut interfaces) = (Vec::new(), Vec::new());
        let mut cursor = node.walk();
        for heritage in node.children(&mut cursor).filter(|c| c.kind() == "class_heritage") {
            let mut clauses = heritage.walk();
            for clause in heritage.children(&mut clauses) {
                match clause.kind() {
                    "extends_clause" => {
                        let mut values = clause.walk();
                        bases.extend(
                            clause
                                .children_by_field_name("value", &mut values)
                                .filter_map(|value| self.supertype_name(value)),
                        );
                    }
                    "implements_clause" => {
                        let mut types = clause.walk();
                        interfaces.extend(
                            clause
                                .named_children(&mut types)
                                .filter_map(|ty| self.supertype_name(ty)),
                        );
                    }
                    _ => {}
                }
            }
        }
        (bases, interfaces)
    }

    fn visit_interface(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "AnonymousInterface".to_string());

        let line = node.start_position().row + 1;

        // Extract type references from interface body (property types, method signatures)
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                match child.kind() {
                    "property_signature" | "public_field_definition" => {
                        if let Some(type_node) = child.child_by_field_name("type") {
                            for type_name in self.extract_type_names(type_node) {
                                self.type_references.push(TypeReference::new(
                                    name.clone(),
                                    type_name,
                                    line,
                                ));
                            }
                        }
                    }
                    "method_signature" => {
                        // the signature itself is a symbol of the interface
                        if let Some(method) = child.child_by_field_name("name") {
                            self.evidence.declarations.push(crate::evidence::TypeDeclaration {
                                kind: crate::evidence::DeclarationKind::MethodSignature {
                                    owner: name.clone(),
                                    owner_line: line,
                                },
                                name: self.node_text(method),
                                line_start: child.start_position().row + 1,
                                line_end: child.end_position().row + 1,
                                exported: true,
                            });
                        }
                        // Extract param and return type refs from method signature
                        if let Some(params) = child.child_by_field_name("parameters") {
                            let mut pcursor = params.walk();
                            for param in params.children(&mut pcursor) {
                                if param.kind() == "required_parameter"
                                    || param.kind() == "optional_parameter"
                                {
                                    if let Some(type_node) = param.child_by_field_name("type") {
                                        for type_name in self.extract_type_names(type_node) {
                                            self.type_references.push(TypeReference::new(
                                                name.clone(),
                                                type_name,
                                                line,
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(return_type) = child.child_by_field_name("return_type") {
                            for type_name in self.extract_type_names(return_type) {
                                self.type_references.push(TypeReference::new(
                                    name.clone(),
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

        // Extract extends clause for interface inheritance
        let mut parent_traits = Vec::new();
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "extends_type_clause" {
                // each `extends` type of the interface, by its simple name.
                let mut types = child.walk();
                for parent in child.children_by_field_name("type", &mut types) {
                    if let Some(parent) = self.supertype_name(parent) {
                        let mut relation = InheritanceRelation::new(name.clone(), parent.clone());
                        relation.order = parent_traits.len();
                        self.inheritance.push(relation);
                        parent_traits.push(parent);
                    }
                }
                let mut ext_cursor = child.walk();
                for ext_child in child.children(&mut ext_cursor) {
                    for type_name in self.extract_type_names(ext_child) {
                        self.type_references.push(TypeReference::new(
                            name.clone(),
                            type_name,
                            line,
                        ));
                    }
                }
            }
        }

        let interface = TraitEntity {
            name,
            visibility: "public".to_string(),
            line_start: line,
            line_end: crate::evidence::SourceRange::declaration(node).end_line,
            required_methods: Vec::new(),
            parent_traits,
            doc_comment: None,
            attributes: Vec::new(),
        };

        self.interfaces.push(interface);
    }

    fn visit_enum(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "AnonymousEnum".to_string());

        // Extract enum members as fields
        let mut fields = Vec::new();
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                if child.kind() == "enum_assignment" || child.kind() == "property_identifier" {
                    let member_name = if child.kind() == "enum_assignment" {
                        child
                            .child_by_field_name("name")
                            .map(|n| self.node_text(n))
                            .unwrap_or_default()
                    } else {
                        self.node_text(child)
                    };

                    if !member_name.is_empty() {
                        let default_value = if child.kind() == "enum_assignment" {
                            child
                                .child_by_field_name("value")
                                .map(|n| self.node_text(n))
                        } else {
                            None
                        };

                        fields.push(Field {
                            name: member_name,
                            type_annotation: None,
                            visibility: "public".to_string(),
                            is_static: true,
                            is_constant: true,
                            default_value,
                        });
                    }
                }
            }
        }

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t))
            .map(|t| t.to_string());

        let class = ClassEntity {
            name,
            visibility: "public".to_string(),
            line_start: node.start_position().row + 1,
            line_end: crate::evidence::SourceRange::declaration(node).end_line,
            is_abstract: false,
            is_interface: false,
            base_classes: Vec::new(),
            implemented_traits: Vec::new(),
            methods: Vec::new(),
            fields,
            doc_comment: None,
            attributes: vec!["enum".to_string()],
            type_parameters: Vec::new(),
            body_prefix,
        };
        self.evidence
            .classes
            .push(crate::evidence::ClassEvidence::from_node(node, self.source));
        self.classes.push(class);
        let uses = self.class_decorator_uses(node);
        if let Some(evidence) = self.evidence.classes.last_mut() {
            evidence.annotation_uses = uses;
        }
    }

    fn visit_import(&mut self, node: Node) {
        // Extract the source (from 'react', './utils', etc.)
        let source = node
            .child_by_field_name("source")
            .map(|n| {
                let text = self.node_text(n);
                // Remove quotes from source
                text.trim_matches(|c| c == '"' || c == '\'').to_string()
            })
            .unwrap_or_default();

        let mut symbols = Vec::new();
        let mut alias = None;
        let mut is_wildcard = false;
        let import_start = self.imports.len();

        // Parse import_clause to extract specifiers
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "import_clause" {
                // Parse the import_clause
                let mut clause_cursor = child.walk();
                for clause_child in child.children(&mut clause_cursor) {
                    match clause_child.kind() {
                        // Default import: import React from 'react'
                        "identifier" => {
                            symbols.push(self.node_text(clause_child));
                        }
                        // Named imports: { useState, useEffect }
                        "named_imports" => {
                            for (symbol, local_alias) in self.extract_named_imports(clause_child) {
                                if local_alias.is_some() {
                                    self.imports.push(ImportRelation {
                                        importer: "current_module".to_string(),
                                        imported: source.clone(),
                                        symbols: vec![symbol],
                                        is_wildcard: false,
                                        alias: local_alias,
                                    });
                                } else {
                                    symbols.push(symbol);
                                }
                            }
                        }
                        // Namespace import: * as Utils
                        "namespace_import" => {
                            is_wildcard = true;
                            // Extract the identifier after 'as'
                            let mut ns_cursor = clause_child.walk();
                            for ns_child in clause_child.children(&mut ns_cursor) {
                                if ns_child.kind() == "identifier" {
                                    alias = Some(self.node_text(ns_child));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let import = ImportRelation {
            importer: "current_module".to_string(),
            imported: source,
            symbols,
            is_wildcard,
            alias,
        };

        if !import.symbols.is_empty()
            || import.alias.is_some()
            || import.is_wildcard
            || self.imports.len() == import_start
        {
            self.imports.push(import);
        }
    }

    fn visit_comment(&mut self, node: Node) {
        let text = self.node_text(node);

        // Only process triple-slash directives
        if !text.starts_with("///") {
            return;
        }

        // Extract path from: /// <reference path="./types.d.ts" />
        // Skip types references (external type packages)
        if let Some(path) = Self::extract_reference_path(&text) {
            let import = ImportRelation {
                importer: "current_module".to_string(),
                imported: path,
                symbols: Vec::new(),
                is_wildcard: false,
                alias: Some("reference".to_string()),
            };
            self.imports.push(import);
        }
    }

    fn extract_reference_path(comment: &str) -> Option<String> {
        // Match: /// <reference path="..." />
        let path_marker = "path=\"";
        if let Some(start) = comment.find(path_marker) {
            let rest = &comment[start + path_marker.len()..];
            if let Some(end) = rest.find('"') {
                let path = &rest[..end];
                if !path.is_empty() {
                    return Some(path.to_string());
                }
            }
        }
        None
    }

    fn extract_named_imports(&self, node: Node) -> Vec<(String, Option<String>)> {
        let mut imports = Vec::new();
        let mut cursor = node.walk();

        for child in node.children(&mut cursor) {
            if child.kind() == "import_specifier" {
                if let Some(name) = child.child_by_field_name("name") {
                    imports.push((
                        self.node_text(name),
                        child
                            .child_by_field_name("alias")
                            .map(|alias| self.node_text(alias)),
                    ));
                }
            }
        }

        imports
    }

    fn extract_parameters(&self, params_node: Node) -> Vec<Parameter> {
        let mut parameters = Vec::new();
        let mut cursor = params_node.walk();

        for child in params_node.children(&mut cursor) {
            if child.kind() == "required_parameter" || child.kind() == "optional_parameter" {
                let name = child
                    .child_by_field_name("pattern")
                    .map(|n| self.node_text(n))
                    .unwrap_or_else(|| "param".to_string());

                let type_annotation = child.child_by_field_name("type").map(|n| self.node_text(n));

                parameters.push(Parameter {
                    name,
                    type_annotation,
                    default_value: None,
                    is_variadic: false,
                });
            }
        }

        parameters
    }

    /// Extract user-defined type names from a type annotation node.
    /// Skips built-in types (string, number, boolean, etc.) and returns
    /// only identifiers that could be user-defined types/interfaces/classes.
    fn extract_type_names(&self, type_node: Node) -> Vec<String> {
        let mut names = Vec::new();
        match type_node.kind() {
            "type_identifier" => {
                let name = self.node_text(type_node);
                if !Self::is_builtin_type(&name) {
                    names.push(name);
                }
            }
            "generic_type" => {
                // e.g., Promise<T>, Array<string> — extract the base type and type args
                let mut cursor = type_node.walk();
                for child in type_node.children(&mut cursor) {
                    names.extend(self.extract_type_names(child));
                }
            }
            "union_type" | "intersection_type" => {
                let mut cursor = type_node.walk();
                for child in type_node.children(&mut cursor) {
                    names.extend(self.extract_type_names(child));
                }
            }
            "array_type" => {
                // e.g., MyType[] — extract element type
                let mut cursor = type_node.walk();
                for child in type_node.children(&mut cursor) {
                    names.extend(self.extract_type_names(child));
                }
            }
            "type_arguments" => {
                // <T, U> — extract each type argument
                let mut cursor = type_node.walk();
                for child in type_node.children(&mut cursor) {
                    names.extend(self.extract_type_names(child));
                }
            }
            "type_annotation" => {
                // type_annotation wraps `: TypeName` — recurse into children
                let mut cursor = type_node.walk();
                for child in type_node.children(&mut cursor) {
                    names.extend(self.extract_type_names(child));
                }
            }
            _ => {}
        }
        names
    }

    fn is_builtin_type(name: &str) -> bool {
        matches!(
            name,
            "string"
                | "number"
                | "boolean"
                | "void"
                | "null"
                | "undefined"
                | "never"
                | "any"
                | "unknown"
                | "object"
                | "symbol"
                | "bigint"
                | "Promise"
                | "Array"
                | "Map"
                | "Set"
                | "Record"
                | "Partial"
                | "Required"
                | "Readonly"
                | "Pick"
                | "Omit"
                | "Exclude"
                | "Extract"
                | "NonNullable"
                | "ReturnType"
                | "Parameters"
                | "InstanceType"
                | "Awaited"
        )
    }

    /// Extract type references from a function/method node's parameters and return type.
    fn extract_type_refs_from_function(&mut self, name: &str, node: Node) {
        let line = node.start_position().row + 1;

        // Extract from parameter type annotations
        if let Some(params_node) = node.child_by_field_name("parameters") {
            let mut cursor = params_node.walk();
            for child in params_node.children(&mut cursor) {
                if child.kind() == "required_parameter" || child.kind() == "optional_parameter" {
                    if let Some(type_node) = child.child_by_field_name("type") {
                        for type_name in self.extract_type_names(type_node) {
                            self.type_references.push(TypeReference::new(
                                name.to_string(),
                                type_name,
                                line,
                            ));
                        }
                    }
                }
            }
        }

        // Extract from return type annotation
        if let Some(return_type_node) = node.child_by_field_name("return_type") {
            for type_name in self.extract_type_names(return_type_node) {
                self.type_references
                    .push(TypeReference::new(name.to_string(), type_name, line));
            }
        }
    }

    /// Visit a call expression and extract the call relationship
    fn visit_call_expression(&mut self, node: Node) {
        // Only record calls if we're inside a function/method
        let caller = self
            .current_function
            .clone()
            .unwrap_or_else(|| "<module>".to_string());

        // Extract the callee name from the call expression
        // call_expression has a "function" field that is the thing being called
        if let Some(function_node) = node.child_by_field_name("function") {
            let function_node = if function_node.kind() == "instantiation_expression" {
                function_node.named_child(0).unwrap_or(function_node)
            } else {
                function_node
            };
            let callee = self.extract_callee_name(function_node);

            // Skip empty or "this" only callees
            if callee.is_empty() {
                return;
            }

            let call_site_line = node.start_position().row + 1;

            let mut call = CallRelation {
                caller: caller.clone(),
                callee,
                call_site_line,
                is_direct: Self::is_named_callee(function_node),
                struct_type: None,
                field_name: None,
            };

            if function_node.kind() == "identifier" && self.callee_is_shadowed(node, &call.callee) {
                call.is_direct = false;
            }
            // a static require of an unshadowed `require` is a dependency.
            if self.evidence.module.commonjs && call.is_direct {
                if let Some(specifier) = crate::module_bindings::require_specifier(node, self.source) {
                    self.imports.push(ImportRelation {
                        importer: "current_module".to_owned(),
                        imported: specifier,
                        symbols: Vec::new(),
                        is_wildcard: false,
                        alias: None,
                    });
                }
            }
            if self.import_receiver_is_shadowed(node, function_node) {
                call.is_direct = false;
            }
            self.evidence.calls.push(crate::evidence::CallEvidence {
                template_scope_blocked: false,
                range: crate::evidence::SourceRange::from_node(node),
                callee: crate::evidence::SourceRange::from_node(function_node),
                owner: self.current_function_index,
                raw_callee: self.node_text(function_node),
                kind: if node
                    .child_by_field_name("arguments")
                    .is_some_and(|args| args.kind() == "template_string")
                {
                    "tagged_template"
                } else {
                    "call"
                },
            });
            self.calls.push(call);
        }
    }

    fn import_receiver_is_shadowed(&self, site: Node, mut expression: Node) -> bool {
        if expression.kind() == "identifier" {
            return false;
        }
        while expression.kind() == "parenthesized_expression" {
            let Some(inner) = expression.named_child(0) else {
                return false;
            };
            expression = inner;
        }
        let member = expression.kind() == "member_expression";
        while expression.kind() == "member_expression" {
            let Some(object) = expression.child_by_field_name("object") else {
                return false;
            };
            expression = object;
        }
        if expression.kind() != "identifier" {
            return false;
        }
        let name = self.node_text(expression);
        if !self.evidence.module.imported_receiver(&name) {
            return false;
        }
        if self.callee_is_shadowed(site, &name) {
            return true;
        }
        if !member {
            return false;
        }
        fn scan(node: Node, root: Node, source: &[u8], name: &str, at: usize, commonjs: &crate::module_bindings::ModuleBindings) -> bool {
            let declaration = matches!(
                node.kind(),
                "function_declaration"
                    | "generator_function_declaration"
                    | "class_declaration"
                    | "abstract_class_declaration"
            ) || (node.id() == root.id()
                && matches!(
                    node.kind(),
                    "function_expression" | "generator_function" | "class"
                ));
            if declaration
                && node
                    .child_by_field_name("name")
                    .is_some_and(|n| n.utf8_text(source).ok() == Some(name))
                && crate::evidence::binding_scope(node, false).contains(at)
            {
                return true;
            }
            if node.kind() == "variable_declarator"
                && node
                    .child_by_field_name("name")
                    .is_some_and(|n| crate::evidence::pattern_contains(n, source, name))
                && crate::evidence::binding_scope(
                    node,
                    node.parent()
                        .is_some_and(|p| p.kind() == "variable_declaration"),
                )
                .contains(at)
                // the require binding is the import itself.
                && !(commonjs.require_binding(node, source))
            {
                return true;
            }
            if node.id() != root.id()
                && matches!(
                    node.kind(),
                    "function_declaration"
                        | "generator_function_declaration"
                        | "function_expression"
                        | "generator_function"
                        | "arrow_function"
                        | "method_definition"
                        | "class_declaration"
                        | "abstract_class_declaration"
                        | "class"
                )
            {
                return false;
            }
            if matches!(
                node.kind(),
                "assignment_expression" | "augmented_assignment_expression" | "update_expression"
            ) && crate::evidence::binding_scope(node, false).contains(at)
            {
                if let Some(mut left) = node
                    .child_by_field_name("left")
                    .or_else(|| node.child_by_field_name("argument"))
                {
                    while matches!(left.kind(), "member_expression" | "subscript_expression") {
                        let Some(object) = left.child_by_field_name("object") else {
                            break;
                        };
                        left = object;
                    }
                    if left.kind() == "identifier" && left.utf8_text(source).ok() == Some(name) {
                        return true;
                    }
                }
            }
            let mut cursor = node.walk();
            let found = node
                .named_children(&mut cursor)
                .any(|n| scan(n, root, source, name, at, commonjs));
            found
        }
        let mut parent = site.parent();
        while let Some(owner) = parent {
            if matches!(
                owner.kind(),
                "program"
                    | "function_declaration"
                    | "generator_function_declaration"
                    | "function_expression"
                    | "generator_function"
                    | "arrow_function"
                    | "method_definition"
                    | "class"
            ) && scan(owner, owner, self.source, &name, site.start_byte(), &self.evidence.module)
            {
                return true;
            }
            parent = owner.parent();
        }
        false
    }

    fn callee_is_shadowed(&self, node: Node, name: &str) -> bool {
        let mut parent = node.parent();
        while let Some(owner) = parent {
            if matches!(
                owner.kind(),
                "function_declaration"
                    | "method_definition"
                    | "arrow_function"
                    | "function_expression"
                    | "generator_function"
                    | "generator_function_declaration"
                    | "program"
            ) && Self::has_value_binding(
                owner,
                self.source,
                name,
                node.start_byte(),
                &self.evidence.module,
            )
            {
                return true;
            }
            parent = owner.parent();
        }
        false
    }

    fn has_value_binding(root: Node, source: &[u8], name: &str, at: usize, commonjs: &crate::module_bindings::ModuleBindings) -> bool {
        fn scan(node: Node, root: Node, source: &[u8], name: &str, at: usize, commonjs: &crate::module_bindings::ModuleBindings) -> bool {
            if node.id() != root.id()
                && matches!(
                    node.kind(),
                    "function_declaration"
                        | "function_expression"
                        | "generator_function"
                        | "generator_function_declaration"
                        | "arrow_function"
                        | "method_definition"
                        | "class_declaration"
                        | "abstract_class_declaration"
                        | "class"
                )
            {
                return false;
            }
            if node.kind() == "arrow_function"
                && node
                    .child_by_field_name("parameter")
                    .is_some_and(|pattern| crate::evidence::pattern_contains(pattern, source, name))
            {
                return true;
            }
            if matches!(node.kind(), "required_parameter" | "optional_parameter") {
                if let Some(pattern) = node
                    .child_by_field_name("pattern")
                    .or_else(|| node.child_by_field_name("name"))
                {
                    if crate::evidence::pattern_contains(pattern, source, name) {
                        return true;
                    }
                }
            }
            if node.kind() == "variable_declarator" {
                let scoped_to_function = node
                    .parent()
                    .is_some_and(|parent| parent.kind() == "variable_declaration");
                if node
                    .child_by_field_name("name")
                    .is_some_and(|pattern| crate::evidence::pattern_contains(pattern, source, name))
                    && crate::evidence::binding_scope(node, scoped_to_function).contains(at)
                    && !crate::evidence::immutable_function_variable(node)
                    // an immutable require binding is an import, not a value.
                    && !(commonjs.require_binding(node, source))
                {
                    return true;
                }
            }
            if node.kind() == "catch_clause"
                && crate::evidence::SourceRange::from_node(node).contains(at)
                && node
                    .child_by_field_name("parameter")
                    .is_some_and(|pattern| crate::evidence::pattern_contains(pattern, source, name))
            {
                return true;
            }
            if node.kind() == "for_in_statement"
                && crate::evidence::SourceRange::from_node(node).contains(at)
                && node
                    .child_by_field_name("left")
                    .is_some_and(|pattern| crate::evidence::pattern_contains(pattern, source, name))
            {
                return true;
            }
            if matches!(
                node.kind(),
                "assignment_expression" | "augmented_assignment_expression" | "update_expression"
            ) && node
                .child_by_field_name("left")
                .or_else(|| node.child_by_field_name("argument"))
                .is_some_and(|pattern| crate::evidence::pattern_contains(pattern, source, name))
            {
                return true;
            }
            let mut cursor = node.walk();
            let found = node
                .named_children(&mut cursor)
                .any(|child| scan(child, root, source, name, at, commonjs));
            found
        }
        scan(root, root, source, name, at, commonjs)
    }

    /// Visit a `new ClassName()` expression — record as a call to the class
    /// and extract generic type arguments as type references.
    fn visit_new_expression(&mut self, node: Node) {
        let caller = self
            .current_function
            .clone()
            .unwrap_or_else(|| "<module>".to_string());

        if let Some(constructor) = node.child_by_field_name("constructor") {
            let class_name = self.extract_callee_name(constructor);
            if !class_name.is_empty() {
                self.evidence.calls.push(crate::evidence::CallEvidence {
                    template_scope_blocked: false,
                    range: crate::evidence::SourceRange::from_node(node),
                    callee: crate::evidence::SourceRange::from_node(constructor),
                    owner: self.current_function_index,
                    raw_callee: self.node_text(constructor),
                    kind: "new",
                });
                self.calls.push(CallRelation {
                    caller: caller.clone(),
                    is_direct: Self::is_named_callee(constructor)
                        && !(constructor.kind() == "identifier"
                            && self.callee_is_shadowed(node, &class_name))
                        && !self.import_receiver_is_shadowed(node, constructor),
                    callee: class_name,
                    call_site_line: node.start_position().row + 1,
                    struct_type: None,
                    field_name: None,
                });
            }
        }

        // Extract generic type arguments: new RequestType<ParamType>()
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "type_arguments" {
                for type_name in self.extract_type_names(child) {
                    self.type_references.push(TypeReference::new(
                        caller.clone(),
                        type_name,
                        node.start_position().row + 1,
                    ));
                }
            }
        }
    }

    /// a bodyless member of a class (`abstract run(): void;`, an overload `m(x: string): void;`).
    fn record_class_signature(&mut self, node: Node) {
        let mut owner = node.parent();
        while let Some(o) = owner.filter(|o| !matches!(o.kind(), "class_declaration" | "abstract_class_declaration" | "class")) {
            owner = o.parent().filter(|_| o.kind() == "class_body");
        }
        let (Some(owner), Some(method)) = (owner, node.child_by_field_name("name")) else {
            return; // object type literal members are not symbols
        };
        let Some(owner_name) = owner.child_by_field_name("name").map(|n| self.node_text(n)) else {
            return;
        };
        self.evidence.declarations.push(crate::evidence::TypeDeclaration {
            kind: crate::evidence::DeclarationKind::MethodSignature {
                owner: owner_name,
                owner_line: owner.start_position().row + 1,
            },
            name: self.node_text(method),
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            exported: true,
        });
    }

    /// `declare function f(): T;` and a top-level overload signature `function f(x: string): T;`.
    fn record_function_signature(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let mut exported = false;
        let mut parent = node.parent();
        while let Some(p) = parent.filter(|p| matches!(p.kind(), "export_statement" | "ambient_declaration")) {
            exported |= p.kind() == "export_statement";
            parent = p.parent();
        }
        self.evidence.declarations.push(crate::evidence::TypeDeclaration {
            kind: crate::evidence::DeclarationKind::FunctionSignature,
            name: self.node_text(name),
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            exported,
        });
    }

    /// the methods an object type declares (`{ key(): string }`) are signatures, like those of an interface.
    pub fn record_object_signatures(&mut self, root: Node) {
        let mut pending = vec![(root, false, String::new())];
        while let Some((n, object, owner)) = pending.pop() {
            if object && n.kind() == "method_signature" {
                if let Some(name) = n.child_by_field_name("name").filter(|k| k.kind() != "computed_property_name") {
                    self.evidence.declarations.push(crate::evidence::TypeDeclaration {
                        kind: crate::evidence::DeclarationKind::MethodSignature { owner: owner.clone(), owner_line: 0 },
                        name: self.node_text(name),
                        line_start: n.start_position().row + 1,
                        line_end: n.end_position().row + 1,
                        exported: false,
                    });
                }
            }
            let alias = n.child_by_field_name("name").filter(|_| n.kind() == "type_alias_declaration");
            let owner = alias.map_or(owner, |k| self.node_text(k));
            let mut cursor = n.walk();
            pending.extend(n.named_children(&mut cursor).map(|k| (k, n.kind() == "object_type", owner.clone())));
        }
    }

    /// `type X = ...` (exported or not, at any nesting) becomes a searchable `Type` symbol.
    fn record_type_alias(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let exported = node.parent().is_some_and(|p| p.kind() == "export_statement");
        self.evidence.declarations.push(crate::evidence::TypeDeclaration {
            kind: crate::evidence::DeclarationKind::TypeAlias,
            name: self.node_text(name),
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            exported,
        });
    }

    /// Visit variable declarations with type annotations: const x: MyType = ...
    /// module-scope `const`/`let`/`var` with a non-function value becomes a searchable symbol.
    fn record_module_variable(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name").filter(|n| n.kind() == "identifier") else {
            return; // destructuring patterns are not one symbol
        };
        let value = node.child_by_field_name("value");
        if value.is_some_and(|v| {
            matches!(v.kind(), "arrow_function" | "function_expression" | "function" | "generator_function" | "class")
        }) {
            return; // functions assigned to variables are already functions
        }
        let Some(declaration) = node.parent().filter(|p| matches!(p.kind(), "lexical_declaration" | "variable_declaration")) else {
            return;
        };
        let container = declaration.parent();
        let exported = container.is_some_and(|c| c.kind() == "export_statement");
        let top = if exported { container.and_then(|c| c.parent()) } else { container };
        if !top.is_some_and(|t| t.kind() == "program") {
            return;
        }
        let keyword = declaration.child(0).map(|k| self.node_text(k)).unwrap_or_default();
        let type_annotation = node
            .child_by_field_name("type")
            .map(|t| self.node_text(t).trim_start_matches(':').trim().to_owned());
        self.evidence.variables.push(crate::evidence::ModuleVariable {
            name: self.node_text(name),
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            exported,
            keyword,
            type_annotation,
        });
    }

    fn visit_variable_type_annotation(&mut self, node: Node) {
        let func_name = match &self.current_function {
            Some(name) => name.clone(),
            None => return,
        };

        // variable_declarator has a "type" field for the type annotation
        if let Some(type_node) = node.child_by_field_name("type") {
            for type_name in self.extract_type_names(type_node) {
                self.type_references.push(TypeReference::new(
                    func_name.clone(),
                    type_name,
                    node.start_position().row + 1,
                ));
            }
        }
    }

    /// Visit `as` casts and `satisfies` expressions — extract the type as a reference.
    fn visit_type_assertion(&mut self, node: Node) {
        let func_name = match &self.current_function {
            Some(name) => name.clone(),
            None => return,
        };

        // tree-sitter: as_expression → expression "as" type
        // satisfies_expression → expression "satisfies" type
        // The type is typically the last meaningful child
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            for type_name in self.extract_type_names(child) {
                self.type_references.push(TypeReference::new(
                    func_name.clone(),
                    type_name,
                    node.start_position().row + 1,
                ));
            }
        }
    }

    /// Extract the callee name from a function node in a call expression
    fn is_named_callee(node: Node) -> bool {
        match node.kind() {
            "parenthesized_expression" | "await_expression" => {
                node.named_child(0).is_some_and(Self::is_named_callee)
            }
            "identifier" | "member_expression" | "subscript_expression" | "import" => true,
            _ => false,
        }
    }

    fn extract_callee_name(&self, node: Node) -> String {
        match node.kind() {
            // Simple identifier: foo()
            "identifier" => self.node_text(node),

            // Member expression: this.foo(), obj.method()
            "member_expression" => {
                let object = node
                    .child_by_field_name("object")
                    .map(|object| self.node_text(object));
                if object.as_deref() == Some("this") {
                    node.child_by_field_name("property")
                        .map(|property| self.node_text(property))
                        .unwrap_or_else(|| self.node_text(node))
                } else {
                    self.node_text(node)
                }
            }

            // Parentheses preserve a named reference; an invocation result
            // remains its full expression, never the original factory name.
            "parenthesized_expression" => node
                .named_child(0)
                .map(|child| self.extract_callee_name(child))
                .unwrap_or_default(),
            // The grammar can attach await to the callee in a generic call.
            // Unwrap only a named operand, never an awaited invocation result.
            "await_expression" => node
                .named_child(0)
                .filter(|child| Self::is_named_callee(*child))
                .map(|child| self.extract_callee_name(child))
                .unwrap_or_else(|| self.node_text(node)),

            _ => self.node_text(node),
        }
    }

    /// Calculate cyclomatic complexity for a function/method body
    fn calculate_complexity(&self, body: Node) -> ComplexityMetrics {
        let mut builder = ComplexityBuilder::new();
        self.calculate_complexity_recursive(body, &mut builder);
        builder.build()
    }

    /// Recursively calculate complexity from a tree-sitter node
    fn calculate_complexity_recursive(&self, node: Node, builder: &mut ComplexityBuilder) {
        match node.kind() {
            // Control flow - branches
            "if_statement" => {
                builder.add_branch();
                builder.enter_scope();
                // Process children
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.calculate_complexity_recursive(child, builder);
                }
                builder.exit_scope();
            }
            "else_clause" => {
                builder.add_branch();
                builder.enter_scope();
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.calculate_complexity_recursive(child, builder);
                }
                builder.exit_scope();
            }
            "switch_statement" => {
                builder.enter_scope();
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.calculate_complexity_recursive(child, builder);
                }
                builder.exit_scope();
            }
            "switch_case" | "switch_default" => {
                builder.add_branch();
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.calculate_complexity_recursive(child, builder);
                }
            }
            "ternary_expression" => {
                builder.add_branch();
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.calculate_complexity_recursive(child, builder);
                }
            }

            // Loops
            "for_statement" | "for_in_statement" | "for_of_statement" | "while_statement"
            | "do_statement" => {
                builder.add_loop();
                builder.enter_scope();
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.calculate_complexity_recursive(child, builder);
                }
                builder.exit_scope();
            }

            // Exception handling
            "try_statement" => {
                builder.enter_scope();
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.calculate_complexity_recursive(child, builder);
                }
                builder.exit_scope();
            }
            "catch_clause" => {
                builder.add_exception_handler();
                builder.enter_scope();
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.calculate_complexity_recursive(child, builder);
                }
                builder.exit_scope();
            }

            // Logical operators
            "binary_expression" => {
                // Check for && or ||
                if let Some(operator) = node.child_by_field_name("operator") {
                    let op_text = self.node_text(operator);
                    if op_text == "&&" || op_text == "||" {
                        builder.add_logical_operator();
                    }
                }
                // Process children
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.calculate_complexity_recursive(child, builder);
                }
            }

            // Optional chaining adds a path but doesn't add complexity per se
            "optional_chain_expression" => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.calculate_complexity_recursive(child, builder);
                }
            }

            // Nullish coalescing adds a branch-like path
            // Usually captured as binary_expression with ?? operator

            // Don't recurse into nested functions/arrows - they have their own complexity
            "function_declaration"
            | "function_expression"
            | "arrow_function"
            | "method_definition" => {
                // Skip nested functions - they are analyzed separately
            }

            // All other nodes - recurse into children
            _ => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.calculate_complexity_recursive(child, builder);
                }
            }
        }
    }
}

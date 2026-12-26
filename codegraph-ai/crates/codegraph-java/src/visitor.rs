// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Visits anonymous classes, enum constants, annotation types,
//   field initializers and initializer blocks, and records annotations and call evidence; adds a varargs test.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST visitor for extracting Java entities

use codegraph_parser_api::{
    CallRelation, ClassEntity, ComplexityBuilder, ComplexityMetrics, FunctionEntity,
    ImplementationRelation, ImportRelation, InheritanceRelation, Parameter, TraitEntity,
    BODY_PREFIX_MAX_CHARS,
    truncate_body_prefix,
};
use tree_sitter::Node;

pub struct JavaVisitor<'a> {
    pub source: &'a [u8],
    pub functions: Vec<FunctionEntity>,
    pub classes: Vec<ClassEntity>,
    pub traits: Vec<TraitEntity>,
    pub imports: Vec<ImportRelation>,
    pub calls: Vec<CallRelation>,
    pub call_owner_indices: Vec<usize>,
    pub evidence: crate::evidence::Evidence,
    pub inheritance: Vec<InheritanceRelation>,
    pub implementations: Vec<ImplementationRelation>,
    current_package: Option<String>,
    current_class: Option<String>,
    current_function: Option<String>,
    current_function_index: Option<usize>,
}

impl<'a> JavaVisitor<'a> {
    pub fn new(source: &'a [u8]) -> Self {
        Self {
            source,
            functions: Vec::new(),
            classes: Vec::new(),
            traits: Vec::new(),
            imports: Vec::new(),
            calls: Vec::new(),
            call_owner_indices: Vec::new(),
            evidence: crate::evidence::Evidence::default(),
            inheritance: Vec::new(),
            implementations: Vec::new(),
            current_package: None,
            current_class: None,
            current_function: None,
            current_function_index: None,
        }
    }

    fn node_text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    pub fn visit_node(&mut self, node: Node) {
        let should_recurse = match node.kind() {
            "package_declaration" => {
                self.visit_package(node);
                false
            }
            "import_declaration" => {
                self.visit_import(node);
                false
            }
            "class_declaration" => {
                self.visit_class(node);
                false // visit_class handles body itself
            }
            "interface_declaration" => {
                self.visit_interface(node);
                false // visit_interface handles body itself
            }
            "enum_declaration" => {
                self.visit_enum(node);
                false // visit_enum handles body itself
            }
            "record_declaration" => {
                self.visit_record(node);
                false // visit_record handles body itself
            }
            "annotation_type_declaration" => {
                self.visit_annotation_type(node);
                false // visit_annotation_type handles body itself
            }
            "class_body" if node.parent().is_some_and(|p| p.kind() == "object_creation_expression") => {
                self.visit_anonymous_class(node.parent().unwrap(), node, "anonymous_class", "anonymous");
                false
            }
            "method_declaration" | "constructor_declaration" => {
                // Only visit if not in a class context (would be double-counted)
                if self.current_class.is_none() {
                    self.visit_method(node);
                }
                false
            }
            // Call expressions - extract call relationships
            "method_invocation" | "object_creation_expression" | "explicit_constructor_invocation" => {
                self.visit_call_expression(node);
                true // Recurse to find nested calls
            }
            _ => true, // Recurse into other nodes
        };

        if should_recurse {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                self.visit_node(child);
            }
        }
    }

    fn visit_package(&mut self, node: Node) {
        // package com.example.app;
        // The package name is in a child node
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "scoped_identifier" || child.kind() == "identifier" {
                self.current_package = Some(self.node_text(child));
                self.evidence.package = self.current_package.clone();
                break;
            }
        }
    }

    fn visit_import(&mut self, node: Node) {
        // import java.util.List;
        // import java.util.*;
        let mut cursor = node.walk();
        let mut imported = String::new();
        let mut is_wildcard = false;

        for child in node.children(&mut cursor) {
            match child.kind() {
                "scoped_identifier" | "identifier" => {
                    imported = self.node_text(child);
                }
                "asterisk" => {
                    is_wildcard = true;
                }
                _ => {}
            }
        }

        if !imported.is_empty() {
            let import = ImportRelation {
                importer: self
                    .current_package
                    .clone()
                    .unwrap_or_else(|| "default".to_string()),
                imported,
                symbols: Vec::new(),
                is_wildcard,
                alias: None,
            };
            self.imports.push(import);
        }
    }

    fn visit_class(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "Class".to_string());

        let qualified_name = self.qualify_name(&name);
        let modifiers = self.extract_modifiers(node);
        let is_abstract = modifiers.contains(&"abstract".to_string());
        let visibility = self.extract_visibility(&modifiers);
        let doc_comment = self.extract_doc_comment(node);

        // Extract superclass (extends)
        let mut base_classes = Vec::new();
        if let Some(superclass) = node.child_by_field_name("superclass") {
            let parent_name = self.extract_type_name(superclass);
            if !parent_name.is_empty() {
                base_classes.push(parent_name.clone());
                self.inheritance.push(InheritanceRelation {
                    child: qualified_name.clone(),
                    parent: parent_name,
                    order: 0,
                });
                self.evidence.inheritance_children.push((node.start_byte(), node.end_byte()));
            }
        }

        // Extract implemented interfaces
        let mut implemented_traits = Vec::new();
        if let Some(interfaces) = node.child_by_field_name("interfaces") {
            self.extract_implemented_interfaces(
                interfaces,
                node,
                &qualified_name,
                &mut implemented_traits,
            );
        }
        self.record_type(node, &name);

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| {
                truncate_body_prefix(t)
            })
            .map(|t| t.to_string());

        let class_entity = ClassEntity {
            name: qualified_name.clone(),
            visibility,
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_abstract,
            is_interface: false,
            base_classes,
            implemented_traits,
            methods: Vec::new(),
            fields: Vec::new(),
            doc_comment,
            attributes: Vec::new(),
            type_parameters: self.extract_type_parameters(node),
            body_prefix,
        };
        self.note_annotations(node, node, "type".to_owned());
        self.classes.push(class_entity);
        self.evidence.class_ranges.push((node.start_byte(), node.end_byte()));

        // Set current class context for method extraction
        let previous_class = self.current_class.take();
        self.current_class = Some(qualified_name);

        // Visit class body to extract methods
        if let Some(body) = node.child_by_field_name("body") {
            self.visit_class_body(body);
        }

        self.current_class = previous_class;
    }

    fn visit_class_body(&mut self, node: Node) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "method_declaration" | "constructor_declaration" => self.visit_method(child),
                "class_declaration" => self.visit_class(child), // Inner class
                "interface_declaration" => self.visit_interface(child), // Inner interface
                "enum_declaration" => self.visit_enum(child),   // Inner enum
                "record_declaration" => self.visit_record(child),
                "annotation_type_declaration" => self.visit_annotation_type(child),
                "annotation_type_element_declaration" => self.visit_method(child),
                "field_declaration" | "constant_declaration" => self.visit_field_initializers(child),
                "static_initializer" => self.visit_initializer(child, child, "static_initializer", true, "static-init"),
                "block" => self.visit_initializer(child, child, "instance_initializer", false, "instance-init"),
                "enum_body_declarations" => self.visit_class_body(child),
                "enum_constant" => self.visit_enum_constant(child),
                _ => {}
            }
        }
    }

    // anonymous types own their declarations and sites.
    fn visit_anonymous_class(&mut self, declaration: Node, body: Node, kind: &'static str, label: &str) {
        let local = format!("<{label}@{}:{}>", declaration.start_position().row + 1, declaration.start_position().column + 1);
        let name = self.current_class.as_ref().map(|outer| format!("{outer}.{local}")).unwrap_or_else(|| self.qualify_name(&local));
        let mut class = ClassEntity::new(name.clone(), declaration.start_position().row + 1, declaration.end_position().row + 1);
        class.visibility = "internal".to_owned();
        class.body_prefix = Some(truncate_body_prefix(&self.node_text(body)).to_owned());
        self.evidence.synthetic_classes.push((self.classes.len(), kind));
        let supers = declaration.child_by_field_name("type").map(|t| vec![self.node_text(t)]).unwrap_or_default();
        self.evidence.types.push(crate::evidence::TypeDecl::from_node(declaration, String::new(), supers, Some(body), self.source));
        self.classes.push(class);
        self.evidence.class_ranges.push((declaration.start_byte(), declaration.end_byte()));
        let previous_class = self.current_class.replace(name);
        let previous_function = self.current_function.take();
        let previous_index = self.current_function_index.take();
        self.visit_class_body(body);
        self.current_class = previous_class;
        self.current_function = previous_function;
        self.current_function_index = previous_index;
    }

    fn visit_enum_constant(&mut self, node: Node) {
        let name = node.child_by_field_name("name").map(|n| self.node_text(n)).unwrap_or_default();
        if let Some(arguments) = node.child_by_field_name("arguments") {
            self.visit_initializer(node, arguments, "enum_constant_initializer", true, &format!("enum-init:{name}"));
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.visit_anonymous_class(node, body, "enum_constant_body", &format!("enum-body:{name}"));
        }
    }

    fn visit_interface(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "Interface".to_string());

        let qualified_name = self.qualify_name(&name);
        let modifiers = self.extract_modifiers(node);
        let visibility = self.extract_visibility(&modifiers);
        let doc_comment = self.extract_doc_comment(node);

        // Extract parent interfaces (extends)
        let mut parent_traits = Vec::new();
        if let Some(extends_interfaces) = node.child_by_field_name("extends_interfaces") {
            let mut cursor = extends_interfaces.walk();
            for child in extends_interfaces.children(&mut cursor) {
                if child.kind() == "type_identifier" || child.kind() == "scoped_type_identifier" {
                    parent_traits.push(self.node_text(child));
                }
            }
        }

        // `extends_interfaces` is a child, not a field, of `interface_declaration`
        let mut extends = Vec::new();
        let mut cursor = node.walk();
        for clause in node.named_children(&mut cursor).filter(|c| c.kind() == "extends_interfaces") {
            let mut inner = clause.walk();
            for child in clause.named_children(&mut inner) {
                if child.kind() == "type_list" {
                    let mut list = child.walk();
                    extends.extend(child.named_children(&mut list).map(|t| self.extract_type_name(t)));
                } else {
                    extends.push(self.extract_type_name(child));
                }
            }
        }
        self.evidence.interface_extends.push(((node.start_byte(), node.end_byte()), extends));

        // Extract required methods
        let required_methods = self.extract_interface_methods(node);
        self.record_type(node, &name);

        let interface_entity = TraitEntity {
            name: qualified_name.clone(),
            visibility,
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            required_methods,
            parent_traits,
            doc_comment,
            attributes: Vec::new(),
        };

        self.note_annotations(node, node, "type".to_owned());
        self.traits.push(interface_entity);
        self.evidence.interface_ranges.push((node.start_byte(), node.end_byte()));

        // Set current class context for method extraction in interface
        let previous_class = self.current_class.take();
        self.current_class = Some(qualified_name);

        // Visit interface body
        if let Some(body) = node.child_by_field_name("body") {
            self.visit_class_body(body);
        }

        self.current_class = previous_class;
    }

    fn visit_enum(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "Enum".to_string());

        let qualified_name = self.qualify_name(&name);
        let modifiers = self.extract_modifiers(node);
        let visibility = self.extract_visibility(&modifiers);
        let doc_comment = self.extract_doc_comment(node);

        // Enums can implement interfaces
        let mut implemented_traits = Vec::new();
        if let Some(interfaces) = node.child_by_field_name("interfaces") {
            self.extract_implemented_interfaces(
                interfaces,
                node,
                &qualified_name,
                &mut implemented_traits,
            );
        }
        self.record_type(node, &name);

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| {
                truncate_body_prefix(t)
            })
            .map(|t| t.to_string());

        let enum_entity = ClassEntity {
            name: qualified_name.clone(),
            visibility,
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_abstract: false,
            is_interface: false,
            base_classes: Vec::new(),
            implemented_traits,
            methods: Vec::new(),
            fields: Vec::new(),
            doc_comment,
            attributes: vec!["enum".to_string()],
            type_parameters: Vec::new(),
            body_prefix,
        };
        self.note_annotations(node, node, "type".to_owned());
        self.classes.push(enum_entity);
        self.evidence.class_ranges.push((node.start_byte(), node.end_byte()));

        // Set current class context for method extraction
        let previous_class = self.current_class.take();
        self.current_class = Some(qualified_name);

        // Visit enum body to extract methods
        if let Some(body) = node.child_by_field_name("body") {
            self.visit_class_body(body);
        }

        self.current_class = previous_class;
    }

    fn visit_record(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "Record".to_string());

        let qualified_name = self.qualify_name(&name);
        let modifiers = self.extract_modifiers(node);
        let visibility = self.extract_visibility(&modifiers);
        let doc_comment = self.extract_doc_comment(node);

        // Records can implement interfaces
        let mut implemented_traits = Vec::new();
        if let Some(interfaces) = node.child_by_field_name("interfaces") {
            self.extract_implemented_interfaces(
                interfaces,
                node,
                &qualified_name,
                &mut implemented_traits,
            );
        }
        self.record_type(node, &name);

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| {
                truncate_body_prefix(t)
            })
            .map(|t| t.to_string());

        let record_entity = ClassEntity {
            name: qualified_name.clone(),
            visibility,
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_abstract: false,
            is_interface: false,
            base_classes: Vec::new(),
            implemented_traits,
            methods: Vec::new(),
            fields: Vec::new(),
            doc_comment,
            attributes: vec!["record".to_string()],
            type_parameters: self.extract_type_parameters(node),
            body_prefix,
        };
        self.note_annotations(node, node, "type".to_owned());
        self.classes.push(record_entity);
        self.evidence.class_ranges.push((node.start_byte(), node.end_byte()));

        // Set current class context for method extraction
        let previous_class = self.current_class.take();
        self.current_class = Some(qualified_name);

        // Visit record body to extract methods
        if let Some(body) = node.child_by_field_name("body") {
            self.visit_class_body(body);
        }

        self.current_class = previous_class;
    }

    // an annotation type is an interface node; its elements are methods without a body.
    fn visit_annotation_type(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "Annotation".to_string());

        let qualified_name = self.qualify_name(&name);
        let modifiers = self.extract_modifiers(node);
        let visibility = self.extract_visibility(&modifiers);
        let doc_comment = self.extract_doc_comment(node);
        let required_methods = self.extract_interface_methods(node);
        self.record_type(node, &name);

        self.note_annotations(node, node, "type".to_owned());
        self.traits.push(TraitEntity {
            name: qualified_name.clone(),
            visibility,
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            required_methods,
            parent_traits: Vec::new(),
            doc_comment,
            attributes: vec!["annotation".to_string()],
        });
        self.evidence.interface_ranges.push((node.start_byte(), node.end_byte()));

        let previous_class = self.current_class.replace(qualified_name);
        if let Some(body) = node.child_by_field_name("body") {
            self.visit_class_body(body);
        }
        self.current_class = previous_class;
    }

    // the declaration's name scope and every supertype written in its header.
    fn record_type(&mut self, node: Node, name: &str) {
        let mut supers = Vec::new();
        for field in ["superclass", "interfaces", "extends_interfaces"] {
            if let Some(clause) = node.child_by_field_name(field) {
                let mut cursor = clause.walk();
                for child in clause.named_children(&mut cursor) {
                    if child.kind() == "type_list" {
                        let mut list = child.walk();
                        supers.extend(child.named_children(&mut list).map(|t| self.extract_type_name(t)));
                    } else {
                        supers.push(self.extract_type_name(child));
                    }
                }
            }
        }
        // the supertypes as written (type arguments included) and the type
        // parameters, for the server's generic model
        let mut written = Vec::new();
        let mut cursor = node.walk();
        let clauses: Vec<Node> = node
            .named_children(&mut cursor)
            .filter(|c| matches!(c.kind(), "superclass" | "super_interfaces" | "extends_interfaces"))
            .collect();
        for clause in clauses {
            let mut inner = clause.walk();
            for child in clause.named_children(&mut inner) {
                if child.kind() == "type_list" {
                    let mut list = child.walk();
                    written.extend(child.named_children(&mut list).map(|t| self.node_text(t)));
                } else {
                    written.push(self.node_text(child));
                }
            }
        }
        let mut parameters = Vec::new();
        if let Some(list) = node.child_by_field_name("type_parameters") {
            let mut c = list.walk();
            for p in list.named_children(&mut c).filter(|p| p.kind() == "type_parameter") {
                let mut d = p.walk();
                let found = p.named_children(&mut d).find(|n| matches!(n.kind(), "type_identifier" | "identifier"));
                if let Some(n) = found {
                    parameters.push(self.node_text(n));
                }
            }
        }
        self.evidence.generic_headers.push(((node.start_byte(), node.end_byte()), written, parameters));
        let body = node.child_by_field_name("body");
        self.evidence.types.push(crate::evidence::TypeDecl::from_node(node, name.to_string(), supers, body, self.source));
    }

    fn visit_field_initializers(&mut self, node: Node) {
        // a field's annotations belong to its declaring type
        let mut owner = node.parent();
        while let Some(n) = owner {
            if matches!(n.kind(), "class_declaration" | "interface_declaration" | "enum_declaration" | "record_declaration"
                | "annotation_type_declaration" | "object_creation_expression" | "enum_constant") {
                break;
            }
            owner = n.parent();
        }
        // an anonymous class or enum constant body has no type node of its own
        let owner = owner.filter(|n| !matches!(n.kind(), "object_creation_expression" | "enum_constant"));
        if let Some(owner) = owner {
            let mut cursor = node.walk();
            let names: Vec<String> = node
                .named_children(&mut cursor)
                .filter(|n| n.kind() == "variable_declarator")
                .filter_map(|d| d.child_by_field_name("name").map(|n| self.node_text(n)))
                .collect();
            for name in names {
                self.note_annotations(owner, node, format!("field:{name}"));
            }
        }
        let interface = node.parent().is_some_and(|n| matches!(n.kind(), "interface_body" | "annotation_type_body"));
        let is_static = interface || self.extract_modifiers(node).iter().any(|m| m == "static");
        let mut cursor = node.walk();
        for declaration in node.named_children(&mut cursor).filter(|n| n.kind() == "variable_declarator") {
            if let Some(value) = declaration.child_by_field_name("value") {
                let field = declaration.child_by_field_name("name").map(|n| self.node_text(n)).unwrap_or_default();
                self.visit_initializer(declaration, value, "field_initializer", is_static, &format!("field-init:{field}"));
            }
        }
    }

    fn visit_initializer(&mut self, declaration: Node, body: Node, kind: &'static str, is_static: bool, label: &str) {
        fn contains_calls(node: Node) -> bool {
            if matches!(node.kind(), "method_invocation" | "object_creation_expression" | "explicit_constructor_invocation") { return true; }
            let mut cursor = node.walk();
            let result = node.named_children(&mut cursor).any(contains_calls);
            result
        }
        if !contains_calls(body) { return; }
        let name = format!("<{label}@{}:{}>", declaration.start_position().row + 1, declaration.start_position().column + 1);
        let mut function = FunctionEntity::new(name.clone(), declaration.start_position().row + 1, declaration.end_position().row + 1).with_signature(format!("Java {kind}"));
        function.parent_class = self.current_class.clone();
        function.visibility = "internal".to_owned();
        function.is_static = is_static;
        function.body_prefix = Some(truncate_body_prefix(&self.node_text(body)).to_owned());
        let index = self.functions.len();
        self.functions.push(function);
        let mut evidence = crate::evidence::Declaration::from_node(declaration, self.source);
        evidence.initializer_kind = Some(kind);
        self.evidence.functions.push(evidence);
        let previous = self.current_function.replace(name);
        let previous_index = self.current_function_index.replace(index);
        // A field value may itself be the call node, unlike a method block.
        if matches!(body.kind(), "method_invocation" | "object_creation_expression" | "explicit_constructor_invocation") {
            self.visit_call_expression(body);
        }
        self.visit_method_body(body);
        self.current_function = previous;
        self.current_function_index = previous_index;
    }

    fn visit_method(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| {
                // For constructors, the name is the same as the class name
                if node.kind() == "constructor_declaration" {
                    self.current_class
                        .clone()
                        .unwrap_or_else(|| "constructor".to_string())
                        .split('.')
                        .next_back()
                        .unwrap_or("constructor")
                        .to_string()
                } else {
                    "method".to_string()
                }
            });

        let modifiers = self.extract_modifiers(node);
        let visibility = self.extract_visibility(&modifiers);
        let is_static = modifiers.contains(&"static".to_string());
        let is_abstract = modifiers.contains(&"abstract".to_string());
        let return_type = self.extract_return_type(node);
        let parameters = self.extract_parameters(node);
        let doc_comment = self.extract_doc_comment(node);

        let complexity = node
            .child_by_field_name("body")
            .map(|body| self.calculate_complexity(body));

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| {
                truncate_body_prefix(t)
            })
            .map(|t| t.to_string());

        let func = FunctionEntity {
            name: name.clone(),
            signature: self.extract_method_signature(node),
            visibility,
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_async: false,
            is_test: self.has_test_annotation(node),
            is_static,
            is_abstract,
            parameters,
            return_type,
            doc_comment,
            attributes: self.extract_annotations(node),
            parent_class: self.current_class.clone(),
            complexity,
            body_prefix,
        };
        let function_index = self.functions.len();
        self.functions.push(func);
        self.evidence.functions.push(crate::evidence::Declaration::from_node(node, self.source));
        // the method's and its parameters' annotations
        self.note_annotations(node, node, "method".to_owned());
        if let Some(parameters) = node.child_by_field_name("parameters") {
            let mut cursor = parameters.walk();
            for parameter in parameters.named_children(&mut cursor) {
                if matches!(parameter.kind(), "formal_parameter" | "spread_parameter" | "receiver_parameter") {
                    let name = parameter
                        .child_by_field_name("name")
                        .or_else(|| {
                            let mut c = parameter.walk();
                            let declarator = parameter.named_children(&mut c).find(|n| n.kind() == "variable_declarator");
                            declarator.and_then(|d| d.child_by_field_name("name"))
                        })
                        .map(|n| self.node_text(n))
                        .unwrap_or_default();
                    self.note_annotations(node, parameter, format!("parameter:{name}"));
                }
            }
        }

        // Set current function context and visit body to extract calls
        let previous_function = self.current_function.take();
        self.current_function = Some(name);
        let previous_index = self.current_function_index.replace(function_index);

        if let Some(body) = node.child_by_field_name("body") {
            self.visit_method_body(body);
        }

        self.current_function = previous_function;
        self.current_function_index = previous_index;
    }

    /// Visit a call expression and extract the call relationship
    fn visit_call_expression(&mut self, node: Node) {
        // Only record calls if we're inside a function/method
        let caller = match &self.current_function {
            Some(name) => name.clone(),
            None => return,
        };

        let callee = self.extract_callee_name(node);

        // Skip empty callees
        if callee.is_empty() {
            return;
        }

        let call_site_line = node.start_position().row + 1;

        let call = CallRelation {
            caller,
            callee,
            call_site_line,
            is_direct: true,
            struct_type: None,
            field_name: None,
        };

        if let Some(owner) = self.current_function_index {
            self.calls.push(call);
            self.call_owner_indices.push(owner);
            self.evidence.calls.push(crate::evidence::Site::from_node(node, self.source, owner));
        }
    }

    /// Extract the callee name from a call expression node
    fn extract_callee_name(&self, node: Node) -> String {
        match node.kind() {
            "explicit_constructor_invocation" => node.child_by_field_name("constructor")
                .map(|n| self.node_text(n)).unwrap_or_default(),
            // Method invocation: obj.method(), method(), Class.staticMethod()
            "method_invocation" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let method_name = self.node_text(name_node);

                    // Check if there's an object/class prefix
                    if let Some(object_node) = node.child_by_field_name("object") {
                        let object_text = self.node_text(object_node);
                        // Skip "this" and "super" prefixes, just return method name
                        if object_text == "this" || object_text == "super" {
                            return method_name;
                        }
                        // For other objects, include the object/class name
                        return format!("{}.{}", object_text, method_name);
                    }

                    method_name
                } else {
                    String::new()
                }
            }
            // Object creation: new ClassName()
            "object_creation_expression" => {
                if let Some(type_node) = node.child_by_field_name("type") {
                    format!("new {}", self.node_text(type_node))
                } else {
                    String::new()
                }
            }
            _ => String::new(),
        }
    }

    /// Visit method body to extract calls
    fn visit_method_body(&mut self, node: Node) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "class_body" if node.kind() == "object_creation_expression" => {
                    self.visit_anonymous_class(node, child, "anonymous_class", "anonymous");
                }
                "class_declaration" | "interface_declaration" | "enum_declaration" | "record_declaration"
                | "annotation_type_declaration" => self.visit_node(child),
                "method_declaration" | "constructor_declaration" => self.visit_method(child),
                "method_invocation" | "object_creation_expression" | "explicit_constructor_invocation" => {
                    self.visit_call_expression(child);
                    // Also recurse into arguments for nested calls
                    self.visit_method_body(child);
                }
                _ => {
                    self.visit_method_body(child);
                }
            }
        }
    }

    fn extract_implemented_interfaces(
        &mut self,
        node: Node,
        declaration: Node,
        class_name: &str,
        implemented_traits: &mut Vec<String>,
    ) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "type_identifier"
                || child.kind() == "scoped_type_identifier"
                || child.kind() == "generic_type"
            {
                let interface_name = self.extract_type_name(child);
                if !interface_name.is_empty() {
                    implemented_traits.push(interface_name.clone());
                    self.implementations.push(ImplementationRelation {
                        implementor: class_name.to_string(),
                        trait_name: interface_name,
                    });
                    self.evidence.implementation_children.push((declaration.start_byte(), declaration.end_byte()));
                }
            }
            // Also handle type_list which contains multiple interfaces
            if child.kind() == "type_list" {
                self.extract_implemented_interfaces(child, declaration, class_name, implemented_traits);
            }
        }
    }

    fn extract_interface_methods(&self, node: Node) -> Vec<FunctionEntity> {
        let mut methods = Vec::new();
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                if matches!(child.kind(), "method_declaration" | "annotation_type_element_declaration") {
                    let name = child
                        .child_by_field_name("name")
                        .map(|n| self.node_text(n))
                        .unwrap_or_else(|| "method".to_string());

                    let modifiers = self.extract_modifiers(child);
                    let visibility = self.extract_visibility(&modifiers);
                    let is_static = modifiers.contains(&"static".to_string());
                    let return_type = self.extract_return_type(child);
                    let parameters = self.extract_parameters(child);

                    let func = FunctionEntity {
                        name,
                        signature: self.extract_method_signature(child),
                        visibility,
                        line_start: child.start_position().row + 1,
                        line_end: child.end_position().row + 1,
                        is_async: false,
                        is_test: false,
                        is_static,
                        is_abstract: true, // Interface methods are abstract
                        parameters,
                        return_type,
                        doc_comment: None,
                        attributes: Vec::new(),
                        parent_class: None,
                        complexity: None,
                        body_prefix: None,
                    };
                    methods.push(func);
                }
            }
        }
        methods
    }

    fn extract_modifiers(&self, node: Node) -> Vec<String> {
        let mut modifiers = Vec::new();
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "modifiers" {
                let mut mod_cursor = child.walk();
                for modifier in child.children(&mut mod_cursor) {
                    let mod_text = self.node_text(modifier);
                    if !mod_text.is_empty()
                        && !mod_text.starts_with('@')
                        && !mod_text.starts_with('(')
                    {
                        modifiers.push(mod_text);
                    }
                }
            }
        }
        modifiers
    }

    fn extract_visibility(&self, modifiers: &[String]) -> String {
        for modifier in modifiers {
            match modifier.as_str() {
                "public" | "private" | "protected" => return modifier.clone(),
                _ => {}
            }
        }
        "package".to_string() // Default Java visibility
    }

    fn extract_return_type(&self, node: Node) -> Option<String> {
        node.child_by_field_name("type")
            .map(|n| self.node_text(n))
            .filter(|t| t != "void")
    }

    fn extract_parameters(&self, node: Node) -> Vec<Parameter> {
        let mut params = Vec::new();
        if let Some(params_node) = node.child_by_field_name("parameters") {
            let mut cursor = params_node.walk();
            for child in params_node.children(&mut cursor) {
                if child.kind() == "formal_parameter" || child.kind() == "spread_parameter" {
                    let is_variadic = child.kind() == "spread_parameter";

                    // Varargs keep the original nested variable_declarator AST.
                    // Read its name/dimensions instead of inventing "param".
                    let declarator = if is_variadic {
                        let mut cursor = child.walk();
                        let nested = child
                            .named_children(&mut cursor)
                            .find(|n| n.kind() == "variable_declarator");
                        nested
                    } else {
                        None
                    };

                    // Extract parameter name
                    let name = child
                        .child_by_field_name("name")
                        .or_else(|| declarator.and_then(|n| n.child_by_field_name("name")))
                        .map(|n| self.node_text(n))
                        .unwrap_or_else(|| "param".to_string());

                    // Extract type
                    let type_annotation = child.child_by_field_name("type").map(|n| {
                        let mut type_text = self.node_text(n);
                        // Handle array types and varargs
                        if let Some(dims) = child
                            .child_by_field_name("dimensions")
                            .or_else(|| declarator.and_then(|n| n.child_by_field_name("dimensions")))
                        {
                            type_text.push_str(&self.node_text(dims));
                        }
                        type_text
                    });

                    let mut param = Parameter::new(name);
                    if let Some(t) = type_annotation {
                        param = param.with_type(t);
                    }
                    if is_variadic {
                        param = param.variadic();
                    }
                    params.push(param);
                }
            }
        }
        params
    }

    fn extract_method_signature(&self, node: Node) -> String {
        self.node_text(node)
            .lines()
            .next()
            .unwrap_or("")
            .to_string()
    }

    fn extract_type_name(&self, node: Node) -> String {
        match node.kind() {
            "type_identifier" | "scoped_type_identifier" => self.node_text(node),
            "generic_type" => {
                // For generic types like List<String>, just get the base type
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if child.kind() == "type_identifier" || child.kind() == "scoped_type_identifier"
                    {
                        return self.node_text(child);
                    }
                }
                self.node_text(node)
            }
            "superclass" => {
                // Superclass node contains the actual type
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if child.kind() == "type_identifier"
                        || child.kind() == "scoped_type_identifier"
                        || child.kind() == "generic_type"
                    {
                        return self.extract_type_name(child);
                    }
                }
                String::new()
            }
            _ => self.node_text(node),
        }
    }

    fn extract_type_parameters(&self, node: Node) -> Vec<String> {
        let mut type_params = Vec::new();
        if let Some(params_node) = node.child_by_field_name("type_parameters") {
            let mut cursor = params_node.walk();
            for child in params_node.children(&mut cursor) {
                if child.kind() == "type_parameter" {
                    type_params.push(self.node_text(child));
                }
            }
        }
        type_params
    }

    fn extract_doc_comment(&self, node: Node) -> Option<String> {
        // Look for preceding block comment (Javadoc)
        if let Some(prev) = node.prev_sibling() {
            if prev.kind() == "block_comment" {
                let comment = self.node_text(prev);
                if comment.starts_with("/**") {
                    return Some(comment);
                }
            }
        }
        None
    }

    /// record the annotations written in `holder`'s modifiers, owned by `owner`'s node
    fn note_annotations(&mut self, owner: Node, holder: Node, element: String) {
        for annotation in self.extract_annotations(holder) {
            self.evidence.annotations.push(((owner.start_byte(), owner.end_byte()), element.clone(), annotation));
        }
    }

    fn extract_annotations(&self, node: Node) -> Vec<String> {
        let mut annotations = Vec::new();
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "modifiers" {
                let mut mod_cursor = child.walk();
                for modifier in child.children(&mut mod_cursor) {
                    if modifier.kind() == "marker_annotation" || modifier.kind() == "annotation" {
                        annotations.push(self.node_text(modifier));
                    }
                }
            }
        }
        annotations
    }

    fn has_test_annotation(&self, node: Node) -> bool {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "modifiers" {
                let mut mod_cursor = child.walk();
                for modifier in child.children(&mut mod_cursor) {
                    if modifier.kind() == "marker_annotation" || modifier.kind() == "annotation" {
                        let text = self.node_text(modifier);
                        if text.contains("@Test")
                            || text.contains("@org.junit")
                            || text.contains("@ParameterizedTest")
                        {
                            return true;
                        }
                    }
                }
            }
        }
        false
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
                // Count the else branch: the Java grammar emits a bare `else`
                // keyword token as a direct child of if_statement (no else_clause
                // wrapper node), so we look for it here.
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if child.kind() == "else" {
                        builder.add_branch();
                        break;
                    }
                }
            }
            "for_statement" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "enhanced_for_statement" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "while_statement" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "do_statement" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "switch_expression" => {
                builder.enter_scope();
            }
            "switch_label" => {
                // Covers both `case X:` and `default:` labels
                builder.add_branch();
            }
            "ternary_expression" => {
                builder.add_branch();
            }
            "catch_clause" => {
                builder.add_exception_handler();
            }
            "finally_clause" => {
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

        // Exit scope for constructs that entered one
        match node.kind() {
            "if_statement"
            | "for_statement"
            | "enhanced_for_statement"
            | "while_statement"
            | "do_statement"
            | "switch_expression" => {
                builder.exit_scope();
            }
            _ => {}
        }
    }

    fn qualify_name(&self, name: &str) -> String {
        if let Some(ref pkg) = self.current_package {
            format!("{}.{}", pkg, name)
        } else {
            name.to_string()
        }
    }
}

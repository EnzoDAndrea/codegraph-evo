// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Handles out-of-line default/delete definitions,
//   requires-clauses, unevaluated operands, friend prototypes, multi-line headers and lexical namespaces for sources
//   with parse errors; adds tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST visitor for extracting C++ entities

use codegraph_parser_api::{
    truncate_body_prefix, CallRelation, ClassEntity, ComplexityBuilder, ComplexityMetrics,
    FunctionEntity, ImplementationRelation, ImportRelation, InheritanceRelation, Parameter,
    TraitEntity,
};
use tree_sitter::Node;

pub struct CppVisitor<'a> {
    pub source: &'a [u8],
    pub functions: Vec<FunctionEntity>,
    pub classes: Vec<ClassEntity>,
    pub traits: Vec<TraitEntity>,
    pub imports: Vec<ImportRelation>,
    pub calls: Vec<CallRelation>,
    pub(crate) evidence: crate::evidence::Evidence,
    pub inheritance: Vec<InheritanceRelation>,
    pub implementations: Vec<ImplementationRelation>,
    current_namespace: Vec<String>,
    current_class: Option<String>,
    current_function: Option<String>,
    current_function_index: Option<usize>,
    /// (B): the lexical namespaces of a source whose parse has errors; they qualify the
    /// namespace-scope declarations in place of the parse tree's `namespace_definition`s
    pub(crate) lexical: Option<&'a crate::macro_scope::LexicalNamespaces>,
}

impl<'a> CppVisitor<'a> {
    pub fn new(source: &'a [u8]) -> Self {
        Self {
            source,
            functions: Vec::new(),
            classes: Vec::new(),
            traits: Vec::new(),
            imports: Vec::new(),
            calls: Vec::new(),
            evidence: crate::evidence::Evidence::default(),
            inheritance: Vec::new(),
            implementations: Vec::new(),
            current_namespace: Vec::new(),
            current_class: None,
            current_function: None,
            current_function_index: None,
            lexical: None,
        }
    }

    fn node_text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    pub fn visit_node(&mut self, node: Node) {
        if self.is_unevaluated(node) {
            return;
        }
        let should_recurse = match node.kind() {
            "namespace_definition" => {
                self.visit_namespace(node);
                false
            }
            "class_specifier" => {
                self.visit_class(node);
                false
            }
            "struct_specifier" => {
                self.visit_struct(node);
                false
            }
            "union_specifier" => {
                self.visit_class_or_struct(node, true);
                false
            }
            "friend_declaration" => {
                let previous_class = self.current_class.take();
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.visit_node(child);
                }
                self.current_class = previous_class;
                false
            }
            "function_definition" => {
                if self.current_class.is_some() {
                    self.visit_method(node);
                } else {
                    self.visit_function(node);
                }
                false
            }
            "macro_declaration" | "macro_statement" => {
                self.evidence
                    .structures
                    .push(crate::evidence::MacroDeclaration {
                        name: node
                            .child_by_field_name("name")
                            .map(|n| self.node_text(n))
                            .unwrap_or_else(|| self.node_text(node)),
                        parent_class: self.current_class.clone(),
                        caller_index: self.current_function_index,
                        source_kind: node.kind().to_owned(),
                        start_byte: node.start_byte(),
                        end_byte: node.end_byte(),
                        line_start: node.start_position().row + 1,
                        line_end: node.end_position().row + 1,
                    });
                false
            }
            "conditional_constructor_definition" => {
                self.visit_conditional_constructor(node);
                false
            }
            "field_declaration" if self.current_class.is_some() => {
                self.visit_field_declaration(node);
                false
            }
            "declaration" if self.current_class.is_some() => {
                self.visit_declaration(node);
                false
            }
            // `R C::m(…) = default;` / `= delete;` at namespace scope, which the grammar
            // reads as a declaration with an initializer, is an out-of-line definition
            "declaration" if self.current_function.is_none() && self.special_out_of_line(node).is_some() => {
                self.visit_special_definition(node);
                false
            }
            "preproc_include" => {
                self.visit_include(node);
                false
            }
            "template_declaration" => {
                self.visit_template(node);
                false
            }
            "enum_specifier" => {
                self.visit_enum(node);
                false
            }
            "call_expression" => {
                self.visit_call_expression(node);
                true
            }
            // `new T(…)` calls a constructor of `T`
            "new_expression" => {
                self.visit_call_expression(node);
                true
            }
            _ => true,
        };

        if should_recurse {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                self.visit_node(child);
            }
        }
    }

    fn visit_namespace(&mut self, node: Node) {
        let name = self.extract_namespace_name(node);

        if let Some(ref ns_name) = name {
            self.current_namespace.push(ns_name.clone());
            // `inline namespace v2 {`, `namespace a::inline b {`
            let mut cursor = node.walk();
            if node.children(&mut cursor).any(|c| c.kind() == "inline") || ns_name.contains("inline ") {
                self.evidence.inline_namespaces.push(self.current_namespace.join("::").replace("inline ", ""));
            }
        }

        // Visit namespace body
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                self.visit_node(child);
            }
        } else {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                self.visit_node(child);
            }
        }

        if name.is_some() {
            self.current_namespace.pop();
        }
    }

    fn extract_namespace_name(&self, node: Node) -> Option<String> {
        if let Some(name) = node.child_by_field_name("name") {
            return Some(self.node_text(name));
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "namespace_identifier" | "identifier" => {
                    return Some(self.node_text(child));
                }
                _ => {}
            }
        }
        None
    }

    fn visit_class(&mut self, node: Node) {
        self.visit_class_or_struct(node, false);
    }

    fn visit_struct(&mut self, node: Node) {
        self.visit_class_or_struct(node, true);
    }

    fn visit_class_or_struct(&mut self, node: Node, is_struct: bool) {
        let source_name = self.extract_type_name(node);
        let anonymous = source_name.is_none();
        let name = source_name.unwrap_or_else(|| format!("_anonymous@{}", node.start_byte()));

        let qualified_name = self.qualify_name(&name, node.start_byte());
        let previous_class = self.current_class.take();
        self.current_class = Some(qualified_name.clone());

        let mut base_classes = Vec::new();
        self.extract_base_classes(node, &qualified_name, &mut base_classes);
        // the class scope for its out-of-class member definitions
        let class_lookup = crate::evidence::class_lookup(node, self.source, base_classes.len());

        let type_params = self.extract_template_params_from_parent(node);
        let doc_comment = self.extract_doc_comment(node);
        let is_abstract = self.is_abstract_class(node);

        let mut attributes = Vec::new();
        if node.kind() == "union_specifier" {
            attributes.push("union".to_string());
        } else if is_struct {
            attributes.push("struct".to_string());
        }
        if anonymous {
            attributes.push("anonymous".to_string());
        }

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t))
            .map(|t| t.to_string());

        let class_entity = ClassEntity {
            name: qualified_name.clone(),
            visibility: if is_struct {
                "public".to_string()
            } else {
                "private".to_string()
            },
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_abstract,
            is_interface: false,
            base_classes,
            implemented_traits: Vec::new(),
            methods: Vec::new(),
            fields: Vec::new(),
            doc_comment,
            attributes,
            type_parameters: type_params,
            body_prefix,
        };

        self.classes.push(class_entity);
        self.evidence
            .classes
            .push((node.start_byte(), node.end_byte()));
        self.evidence.class_lookups.push(class_lookup);
        // the line of the class's `Q_OBJECT` / `Q_GADGET`
        self.evidence.qt_meta.push(crate::evidence::qt_meta_line(node, self.source, &self.evidence.class_macros));
        self.evidence
            .class_branches
            .push(crate::evidence::class_branch(node, self.source));

        // Visit class body
        if let Some(body) = node.child_by_field_name("body") {
            self.visit_class_body(body);
        }

        self.current_class = previous_class;
    }

    fn visit_class_body(&mut self, node: Node) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "function_definition" => self.visit_method(child),
                "declaration" => self.visit_declaration(child),
                "field_declaration" => self.visit_field_declaration(child),
                "class_specifier" => self.visit_class(child),
                "struct_specifier" => self.visit_struct(child),
                _ => self.visit_node(child),
            }
        }
    }

    fn visit_nested_entities(&mut self, node: Node) {
        let mut cursor = node.walk();
        let mut values_cursor = node.walk();
        let values: Vec<_> = node
            .children_by_field_name("default_value", &mut values_cursor)
            .collect();
        for child in node.named_children(&mut cursor) {
            if values.iter().any(|value| value.id() == child.id()) {
                continue;
            }
            if matches!(
                child.kind(),
                "function_definition"
                    | "class_specifier"
                    | "struct_specifier"
                    | "union_specifier"
                    | "enum_specifier"
                    | "template_declaration"
                    | "friend_declaration"
                    | "field_declaration"
            ) {
                self.visit_node(child);
            } else {
                self.visit_nested_entities(child);
            }
        }
    }

    fn method_declarator(node: Node) -> Option<Node> {
        if node.kind() == "operator_cast" {
            return Some(node);
        }
        if node.kind() == "function_declarator"
            && node
                .child_by_field_name("declarator")
                .is_some_and(|d| d.kind() != "parenthesized_declarator")
        {
            return Some(node);
        }
        let mut cursor = node.walk();
        let result = node
            .named_children(&mut cursor)
            .find_map(Self::method_declarator);
        result
    }

    fn has_field_call(&self, node: Node) -> bool {
        if self.is_unevaluated(node)
            || matches!(
                node.kind(),
                "function_definition"
                    | "class_specifier"
                    | "struct_specifier"
                    | "union_specifier"
                    | "enum_specifier"
                    | "template_declaration"
                    | "friend_declaration"
            )
        {
            return false;
        }
        if matches!(node.kind(), "call_expression" | "new_expression") {
            return true;
        }
        let mut cursor = node.walk();
        let result = node
            .named_children(&mut cursor)
            .any(|child| self.has_field_call(child));
        result
    }

    fn visit_field_expression(&mut self, node: Node) {
        if self.is_unevaluated(node)
            || matches!(
                node.kind(),
                "function_definition"
                    | "class_specifier"
                    | "struct_specifier"
                    | "union_specifier"
                    | "enum_specifier"
                    | "template_declaration"
                    | "friend_declaration"
            )
        {
            return;
        }
        if matches!(node.kind(), "call_expression" | "new_expression") {
            self.visit_call_expression(node);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.visit_field_expression(child);
        }
    }

    fn visit_field_declaration(&mut self, node: Node) {
        let mut cursor = node.walk();
        let declarators: Vec<_> = node
            .children_by_field_name("declarator", &mut cursor)
            .collect();
        let mut variable = declarators.is_empty();
        for declarator in &declarators {
            if let Some(method) = Self::method_declarator(*declarator) {
                self.visit_method_declaration(node, method);
            } else {
                variable = true;
            }
        }
        self.visit_nested_entities(node);
        let mut cursor = node.walk();
        let defaults: Vec<_> = node
            .children_by_field_name("default_value", &mut cursor)
            .collect();
        let mut cursor = node.walk();
        let expressions: Vec<_> = node
            .named_children(&mut cursor)
            .filter(|child| !declarators.iter().any(|d| d.id() == child.id()))
            .collect();
        if (variable && !defaults.is_empty()) || expressions.iter().any(|n| self.has_field_call(*n))
        {
            let mut scope = FunctionEntity::new(
                &format!("_field_initializer@{}", node.start_byte()),
                node.start_position().row + 1,
                node.end_position().row + 1,
            );
            scope.parent_class = self.current_class.clone();
            scope.signature = self.node_text(node).lines().next().unwrap_or("").to_owned();
            self.functions.push(scope);
            let index = self.functions.len() - 1;
            let mut ast = crate::evidence::FunctionEvidence::new(node, self.source, true);
            ast.source_kind = if node.has_error() {
                "field_recovery"
            } else {
                "field_initializer"
            }
            .to_owned();
            self.evidence.functions.push(ast);
            let previous_index = self.current_function_index.replace(index);
            let previous_function = self
                .current_function
                .replace(self.functions[index].name.clone());
            for value in &defaults {
                self.visit_nested_entities(*value);
            }
            for expression in expressions {
                self.visit_field_expression(expression);
            }
            self.current_function = previous_function;
            self.current_function_index = previous_index;
        }
    }

    fn visit_conditional_constructor(&mut self, node: Node) {
        fn headers<'n>(node: Node<'n>, out: &mut Vec<Node<'n>>) {
            if matches!(
                node.kind(),
                "conditional_constructor_header" | "conditional_constructor_declarator"
            ) {
                out.push(node);
                return;
            }
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                headers(child, out);
            }
        }
        let mut variants = Vec::new();
        headers(node, &mut variants);
        for header in variants {
            if let Some(declarator) = header.child_by_field_name("declarator") {
                self.visit_method_declaration(header, declarator);
                if let Some(function) = self.functions.last_mut() {
                    function.attributes.push("conditional_header".to_owned());
                }
            }
        }
        let name = format!("_conditional@{}", node.start_byte());
        let mut function = FunctionEntity::new(
            &name,
            node.start_position().row + 1,
            node.end_position().row + 1,
        );
        function.parent_class = self.current_class.clone();
        function.attributes = vec!["synthetic".to_owned(), "conditional_body".to_owned()];
        function.body_prefix = Some(truncate_body_prefix(&self.node_text(node)).to_owned());
        self.functions.push(function);
        let index = self.functions.len() - 1;
        let mut evidence =
            crate::evidence::FunctionEvidence::new(node, self.source, self.current_class.is_some());
        evidence.source_kind = "conditional_body".to_owned();
        evidence.definition_reason = Some("conditional_body");
        evidence.body_uncertain = true;
        self.evidence.functions.push(evidence);
        let previous_index = self.current_function_index.replace(index);
        let previous_function = self.current_function.replace(name);
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.visit_function_body(child);
        }
        self.current_function = previous_function;
        self.current_function_index = previous_index;
    }

    fn visit_method_declaration(&mut self, decl_node: Node, func_declarator: Node) {
        let name = self.extract_declarator_name(func_declarator);
        if name.is_none() {
            return;
        }
        // outside a class (namespace-scope or `friend` template prototypes) the name is
        // qualified by its namespace as the definitions are; a member keeps its leaf with `parent_class`
        let name = match self.current_class {
            Some(_) => name.unwrap(),
            None => self.qualify_name(&name.unwrap(), decl_node.start_byte()),
        };

        let params = self.extract_parameters(func_declarator);
        let return_type = self.extract_return_type(decl_node);
        let visibility = self.extract_visibility(decl_node);
        let is_static = self.has_storage_class(decl_node, "static");
        let is_virtual = self.has_specifier(decl_node, "virtual");

        let mut func = FunctionEntity::new(
            &name,
            decl_node.start_position().row + 1,
            decl_node.end_position().row + 1,
        )
        .with_visibility(&visibility)
        .with_signature(self.header_text(decl_node));

        func.parameters = params;
        func.return_type = return_type;
        func.is_static = is_static;
        func.parent_class = self.current_class.clone();
        func.body_prefix = None; // Declaration only, no body

        if is_virtual {
            func.attributes.push("virtual".to_string());
        }

        self.functions.push(func);
        self.evidence
            .functions
            .push(crate::evidence::FunctionEvidence::new(
                decl_node,
                self.source,
                self.current_class.is_some(),
            ));
    }

    fn visit_declaration(&mut self, node: Node) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            // a conversion function declared in a class (`explicit operator bool() const;`)
            if child.kind() == "function_declarator"
                || (child.kind() == "operator_cast" && self.current_class.is_some())
            {
                self.visit_method_declaration(node, child);
                self.visit_nested_entities(node);
                return;
            }
            // `template <typename T> const T& get() const;`: the function under the `&` or `*` of its result
            if matches!(child.kind(), "reference_declarator" | "pointer_declarator")
                && (self.current_class.is_some() || node.parent().is_some_and(|p| p.kind() == "template_declaration"))
            {
                let mut inner = child;
                while matches!(inner.kind(), "reference_declarator" | "pointer_declarator") {
                    let mut c = inner.walk();
                    let next = inner.child_by_field_name("declarator").or_else(|| inner.named_children(&mut c).find(|x| x.kind().ends_with("declarator")));
                    let Some(next) = next else { break };
                    inner = next;
                }
                if inner.kind() == "function_declarator" && inner.child_by_field_name("declarator").is_some_and(|d| d.kind() != "parenthesized_declarator") {
                    self.visit_method_declaration(node, inner);
                    self.visit_nested_entities(node);
                    return;
                }
            }
            if child.kind() == "init_declarator" {
                let mut inner_cursor = child.walk();
                for inner_child in child.children(&mut inner_cursor) {
                    if inner_child.kind() == "function_declarator" {
                        self.visit_method_declaration(node, inner_child);
                        self.visit_nested_entities(node);
                        return;
                    }
                }
            }
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.visit_node(child);
        }
    }

    fn visit_function(&mut self, node: Node) {
        let declarator = node.child_by_field_name("declarator");
        if declarator.is_none() {
            return;
        }
        let declarator = declarator.unwrap();

        let name = self.extract_declarator_name(declarator);
        if name.is_none() {
            return;
        }
        let name = name.unwrap();

        let qualified_name = if let Some(ref class) = self.current_class {
            format!("{}::{}", class, name)
        } else {
            self.qualify_name(&name, node.start_byte())
        };

        let params = self.extract_parameters(declarator);
        let return_type = self.extract_return_type(node);
        let is_static = self.has_storage_class(node, "static");
        let is_virtual = self.has_specifier(node, "virtual");
        let doc_comment = self.extract_doc_comment(node);

        let mut func = FunctionEntity::new(
            &qualified_name,
            node.start_position().row + 1,
            node.end_position().row + 1,
        )
        .with_visibility(self.extract_visibility(node))
        .with_signature(self.header_text(node));

        func.parameters = params;
        func.return_type = return_type;
        func.is_static = is_static;
        func.is_async = self.is_coroutine(node);
        func.doc_comment = doc_comment;
        func.parent_class = self.current_class.clone();
        func.complexity = node
            .child_by_field_name("body")
            .map(|body| self.calculate_complexity(body));
        func.body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t))
            .map(|t| t.to_string());

        if is_virtual {
            func.attributes.push("virtual".to_string());
        }

        self.functions.push(func);

        // Keep AST call-sites attached to this exact definition, including overloads.
        let function_index = self.functions.len() - 1;
        self.evidence
            .functions
            .push(crate::evidence::FunctionEvidence::new(
                node,
                self.source,
                self.current_class.is_some(),
            ));
        let previous_index = self.current_function_index.replace(function_index);
        // Set current function context and visit body
        let previous_function = self.current_function.take();
        self.current_function = Some(qualified_name);

        // Preserve evaluated body/initializers and uncertain/default header sites once.
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.visit_function_body(child);
        }
        self.visit_template_requires(node);

        self.current_function = previous_function;
        self.current_function_index = previous_index;
    }

    /// a declaration whose single declarator is `init_declarator` = a function declarator
    /// (possibly under `&`/`*`) with a qualified name (or an unqualified one), initialized
    /// by exactly `default` or `delete`: the declarator and the kind.
    fn special_out_of_line<'n>(&self, node: Node<'n>) -> Option<(Node<'n>, &'static str)> {
        let mut cursor = node.walk();
        let declarators: Vec<Node<'n>> = node.children_by_field_name("declarator", &mut cursor).collect();
        let [init] = declarators[..] else { return None };
        if init.kind() != "init_declarator" {
            return None;
        }
        let value = init.child_by_field_name("value")?;
        // also `= delete("reason")`
        let kind = crate::evidence::special_value(value, self.source)?;
        let declarator = init.child_by_field_name("declarator")?;
        let mut function = declarator;
        while function.kind() != "function_declarator" {
            if !matches!(function.kind(), "reference_declarator" | "pointer_declarator") {
                return None;
            }
            let mut c = function.walk();
            let inner = function.child_by_field_name("declarator").or_else(|| {
                function.named_children(&mut c).find(|x| x.kind().ends_with("declarator"))
            })?;
            function = inner;
        }
        // an unqualified name (a free function, also a `friend` in a class body) too
        matches!(
            function.child_by_field_name("declarator")?.kind(),
            "qualified_identifier" | "identifier" | "operator_name"
        )
        .then_some((declarator, kind))
    }

    /// The first line of a function, or its whole header on one line when the declarator goes on below it: a
    /// return type on its own line (`inline int\nBox::size() const`), parameters on several lines.
    fn header_text(&self, node: Node) -> String {
        fn declarator(n: Node) -> Option<Node> {
            if n.kind() == "function_declarator" {
                return Some(n);
            }
            if matches!(n.kind(), "compound_statement" | "field_initializer_list") {
                return None;
            }
            let mut c = n.walk();
            let children: Vec<Node> = n.named_children(&mut c).collect();
            children.into_iter().find_map(declarator)
        }
        let first = self.node_text(node).lines().next().unwrap_or("").to_owned();
        let Some(d) = node.child_by_field_name("declarator").and_then(declarator).filter(|d| d.end_position().row > node.start_position().row) else { return first };
        let header = self.source.get(node.start_byte()..d.end_byte()).map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
        // (a comment to the end of its line would hide the rest)
        let lines: Vec<&str> = header.lines().map(|l| l.split("//").next().unwrap_or(l)).collect();
        lines.join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// the out-of-line `= default` / `= delete` definition as a function without a body.
    fn visit_special_definition(&mut self, node: Node) {
        let Some((declarator, _)) = self.special_out_of_line(node) else { return };
        let Some(name) = self.extract_declarator_name(declarator) else { return };
        let qualified_name = self.qualify_name(&name, node.start_byte());
        let mut func = FunctionEntity::new(
            &qualified_name,
            node.start_position().row + 1,
            node.end_position().row + 1,
        )
        .with_visibility(self.extract_visibility(node))
        .with_signature(self.header_text(node));
        func.parameters = self.extract_parameters_of(declarator);
        func.return_type = self.extract_return_type(node);
        func.doc_comment = self.extract_doc_comment(node);
        self.functions.push(func);
        self.evidence
            .functions
            .push(crate::evidence::FunctionEvidence::new(node, self.source, false));
    }

    /// The parameters of the function declarator under `declarator` (`&`/`*` declarators followed).
    fn extract_parameters_of(&self, declarator: Node) -> Vec<Parameter> {
        let mut node = declarator;
        loop {
            if node.kind() == "function_declarator" {
                return self.extract_parameters(node);
            }
            let mut c = node.walk();
            let inner = node
                .child_by_field_name("declarator")
                .or_else(|| node.named_children(&mut c).find(|x| x.kind().ends_with("declarator")));
            match inner {
                Some(inner) => node = inner,
                None => return Vec::new(),
            }
        }
    }

    fn visit_method(&mut self, node: Node) {
        let declarator = node.child_by_field_name("declarator");
        if declarator.is_none() {
            return;
        }
        let declarator = declarator.unwrap();

        let name = self.extract_declarator_name(declarator);
        if name.is_none() {
            return;
        }
        let name = name.unwrap();

        let params = self.extract_parameters(declarator);
        let return_type = self.extract_return_type(node);
        let visibility = self.extract_visibility(node);
        let is_static = self.has_storage_class(node, "static");
        let is_virtual = self.has_specifier(node, "virtual");
        let is_const = self.is_const_method(declarator);
        let doc_comment = self.extract_doc_comment(node);

        let mut func = FunctionEntity::new(
            &name,
            node.start_position().row + 1,
            node.end_position().row + 1,
        )
        .with_visibility(&visibility)
        .with_signature(self.header_text(node));

        func.parameters = params;
        func.return_type = return_type;
        func.is_static = is_static;
        func.is_async = self.is_coroutine(node);
        func.doc_comment = doc_comment;
        func.parent_class = self.current_class.clone();
        func.complexity = node
            .child_by_field_name("body")
            .map(|body| self.calculate_complexity(body));
        func.body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t))
            .map(|t| t.to_string());

        if is_virtual {
            func.attributes.push("virtual".to_string());
        }
        if is_const {
            func.attributes.push("const".to_string());
        }

        self.functions.push(func);

        // Keep AST call-sites attached to this exact definition, including overloads.
        let function_index = self.functions.len() - 1;
        self.evidence
            .functions
            .push(crate::evidence::FunctionEvidence::new(
                node,
                self.source,
                self.current_class.is_some(),
            ));
        let previous_index = self.current_function_index.replace(function_index);
        // Set current function context and visit body
        let previous_function = self.current_function.take();
        self.current_function = Some(name);

        // Preserve evaluated body/initializers and uncertain/default header sites once.
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.visit_function_body(child);
        }
        self.visit_template_requires(node);

        self.current_function = previous_function;
        self.current_function_index = previous_index;
    }

    /// `template <class T> requires requires(T t) { f(t); } …`
    fn visit_template_requires(&mut self, node: Node) {
        let Some(header) = node.parent().filter(|p| p.kind() == "template_declaration") else { return };
        let mut cursor = header.walk();
        for clause in header.named_children(&mut cursor).filter(|c| c.kind() == "requires_clause") {
            self.visit_function_body(clause);
        }
    }

    /// the operand is checked by the compiler and never run: its calls are recorded as such.
    #[inline(never)]
    fn visit_unevaluated(&mut self, node: Node) {
        self.evidence.unevaluated += 1;
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.visit_function_body(child);
        }
        self.evidence.unevaluated -= 1;
    }

    fn visit_function_body(&mut self, node: Node) {
        if self.is_unevaluated(node) || matches!(node.kind(), "requires_clause" | "requires_expression") {
            self.visit_unevaluated(node);
            return;
        }
        if matches!(
            node.kind(),
            "class_specifier"
                | "struct_specifier"
                | "union_specifier"
                | "enum_specifier"
                | "function_definition"
                | "macro_statement"
        ) {
            self.visit_node(node);
            return;
        }
        if let Some(index) = self.current_function_index.filter(|_| self.evidence.unevaluated == 0) {
            self.evidence.record_construction(node, self.source, index);
        }
        if matches!(node.kind(), "call_expression" | "new_expression") {
            self.visit_call_expression(node);
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit_function_body(child);
        }
    }

    /// these operands name functions without invoking
    /// them. The pinned grammar represents noexcept(expr) as a call-shaped
    /// node, so recognize that reserved keyword without filtering real callees.
    fn is_unevaluated(&self, node: Node) -> bool {
        matches!(
            node.kind(),
            "sizeof_expression" | "decltype" | "noexcept_expression"
        ) || (node.kind() == "call_expression"
            && node
                .child_by_field_name("function")
                .is_some_and(|function| {
                    function.kind() == "identifier" && self.node_text(function) == "noexcept"
                }))
    }

    fn visit_call_expression(&mut self, node: Node) {
        let caller = match &self.current_function {
            Some(name) => name.clone(),
            None => return,
        };

        let callee = self.extract_callee_name(node);
        if callee.is_empty() {
            return;
        }

        let call = CallRelation {
            caller,
            callee,
            call_site_line: node.start_position().row + 1,
            is_direct: true,
            struct_type: None,
            field_name: None,
        };

        if let Some(index) = self.current_function_index {
            self.evidence.record(node, self.source, index);
        }
        self.calls.push(call);
    }

    fn extract_callee_name(&self, node: Node) -> String {
        // the constructed type of `new T(…)`; `new T[n]` and `new int(…)` call no constructor of the
        // repository
        if node.kind() == "new_expression" {
            let Some(ty) = node.child_by_field_name("type") else { return String::new() };
            // `new T` / `new T[n]` default-construct `T`; `new T*[n]` and `new T&…`
            // allocate no object of class type
            if node.child_by_field_name("arguments").is_none() {
                // tree-sitter may end the expression before a pointer declarator (`new T` `*[n]`): a pointer can
                // never be multiplied, so a `*`/`&` right after `new T` is part of the allocated type
                let rest = &self.source[ty.end_byte().min(node.end_byte())..(node.end_byte() + 2).min(self.source.len())];
                let rest = String::from_utf8_lossy(rest);
                if rest.trim_start().starts_with(['*', '&']) {
                    return String::new();
                }
            }
            let ty = match ty.kind() {
                "template_type" => ty.child_by_field_name("name").unwrap_or(ty),
                "type_identifier" | "qualified_identifier" => ty,
                _ => return String::new(),
            };
            return self.node_text(ty);
        }
        if let Some(function) = node.child_by_field_name("function") {
            match function.kind() {
                "identifier" | "field_identifier" => self.node_text(function),
                "qualified_identifier" => self.node_text(function),
                "field_expression" => {
                    if let Some(field) = function.child_by_field_name("field") {
                        self.node_text(field)
                    } else {
                        self.node_text(function)
                    }
                }
                "template_function" => {
                    if let Some(name) = function.child_by_field_name("name") {
                        self.node_text(name)
                    } else {
                        self.node_text(function)
                    }
                }
                _ => self.node_text(function),
            }
        } else {
            String::new()
        }
    }

    fn visit_template(&mut self, node: Node) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "class_specifier" => self.visit_class(child),
                "struct_specifier" => self.visit_struct(child),
                "function_definition" => {
                    if self.current_class.is_some() {
                        self.visit_method(child);
                    } else {
                        self.visit_function(child);
                    }
                }
                "declaration" => self.visit_declaration(child),
                // `template <…> friend R f(…);` declares a function template of the
                // namespace: a prototype like the namespace-scope ones
                "friend_declaration" => match Self::friend_prototype(child) {
                    Some((declaration, declarator)) => {
                        let previous_class = self.current_class.take();
                        self.visit_method_declaration(declaration, declarator);
                        self.current_class = previous_class;
                    }
                    None => self.visit_node(child),
                },
                _ => self.visit_node(child),
            }
        }
    }

    /// the `declaration` of a friend function prototype with an unqualified name
    /// (identifier or operator) and its function declarator.
    fn friend_prototype(friend: Node) -> Option<(Node, Node)> {
        let mut cursor = friend.walk();
        let declaration = friend.named_children(&mut cursor).find(|x| x.kind() == "declaration")?;
        let mut cursor = declaration.walk();
        let declarators: Vec<Node> = declaration.children_by_field_name("declarator", &mut cursor).collect();
        let [declarator] = declarators[..] else { return None };
        let mut function = declarator;
        while function.kind() != "function_declarator" {
            if !matches!(function.kind(), "reference_declarator" | "pointer_declarator") {
                return None;
            }
            let mut c = function.walk();
            let inner = function
                .child_by_field_name("declarator")
                .or_else(|| function.named_children(&mut c).find(|x| x.kind().ends_with("declarator")))?;
            function = inner;
        }
        matches!(function.child_by_field_name("declarator")?.kind(), "identifier" | "operator_name")
            .then_some((declaration, function))
    }

    fn visit_enum(&mut self, node: Node) {
        // only the `name` field names an enum; `enum : std::uint32_t { … }` is unnamed (its
        // underlying type is the `base` field)
        let source_name = node.child_by_field_name("name").map(|n| self.node_text(n));
        let anonymous = source_name.is_none();
        let name = source_name.unwrap_or_else(|| format!("_anonymous_enum@{}", node.start_byte()));

        let qualified_name = self.qualify_name(&name, node.start_byte());
        let is_enum_class = self.is_enum_class(node);
        let doc_comment = self.extract_doc_comment(node);

        let mut attributes = vec!["enum".to_string()];
        if anonymous {
            attributes.push("anonymous".to_string());
        }
        if is_enum_class {
            attributes.push("enum_class".to_string());
        }

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t))
            .map(|t| t.to_string());

        let enum_entity = ClassEntity {
            name: qualified_name,
            visibility: "public".to_string(),
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_abstract: false,
            is_interface: false,
            base_classes: Vec::new(),
            implemented_traits: Vec::new(),
            methods: Vec::new(),
            fields: Vec::new(),
            doc_comment,
            attributes,
            type_parameters: Vec::new(),
            body_prefix,
        };

        self.classes.push(enum_entity);
        self.evidence
            .classes
            .push((node.start_byte(), node.end_byte()));
        self.evidence.class_lookups.push(None);
        self.evidence.qt_meta.push(None);
        self.evidence
            .class_branches
            .push(crate::evidence::class_branch(node, self.source));
        let previous_class = self
            .current_class
            .replace(self.classes.last().unwrap().name.clone());
        self.visit_nested_entities(node);
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for item in body.named_children(&mut cursor) {
                if item.kind() != "enumerator" {
                    continue;
                }
                let Some(value) = item.child_by_field_name("value") else {
                    continue;
                };
                if !self.has_field_call(value) {
                    continue;
                }
                let mut scope = FunctionEntity::new(
                    &format!("_enum_initializer@{}", item.start_byte()),
                    item.start_position().row + 1,
                    item.end_position().row + 1,
                );
                scope.parent_class = self.current_class.clone();
                scope.signature = self.node_text(item);
                self.functions.push(scope);
                let index = self.functions.len() - 1;
                let mut ast = crate::evidence::FunctionEvidence::new(item, self.source, true);
                ast.source_kind = "enum_initializer".to_owned();
                self.evidence.functions.push(ast);
                let previous_index = self.current_function_index.replace(index);
                let previous_function = self
                    .current_function
                    .replace(self.functions[index].name.clone());
                self.visit_nested_entities(value);
                self.visit_field_expression(value);
                self.current_function_index = previous_index;
                self.current_function = previous_function;
            }
        }
        self.current_class = previous_class;
    }

    fn visit_include(&mut self, node: Node) {
        let mut path = String::new();
        let mut is_system = false;

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "system_lib_string" => {
                    path = self.node_text(child);
                    path = path
                        .trim_start_matches('<')
                        .trim_end_matches('>')
                        .to_string();
                    is_system = true;
                }
                "string_literal" => {
                    path = self.node_text(child);
                    path = path.trim_matches('"').to_string();
                    is_system = false;
                }
                _ => {}
            }
        }

        if !path.is_empty() {
            let import = ImportRelation {
                importer: "file".to_string(),
                imported: path,
                symbols: Vec::new(),
                is_wildcard: true,
                alias: if is_system {
                    Some("system".to_string())
                } else {
                    None
                },
            };
            self.imports.push(import);
            // the point of the `#include`
            self.evidence.include_lines.push(node.start_position().row + 1);
            self.evidence.include_starts.push(node.start_byte());
        }
    }

    // Helper methods

    fn extract_type_name(&self, node: Node) -> Option<String> {
        if let Some(name_node) = node.child_by_field_name("name") {
            return Some(self.node_text(name_node));
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "type_identifier" || child.kind() == "identifier" {
                return Some(self.node_text(child));
            }
        }
        None
    }

    fn extract_declarator_name(&self, node: Node) -> Option<String> {
        if node.kind() == "operator_cast" {
            return Some(
                self.node_text(node)
                    .split('(')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string(),
            );
        }
        if let Some(decl) = node.child_by_field_name("declarator") {
            return self.extract_declarator_name(decl);
        }

        match node.kind() {
            "identifier" | "field_identifier" | "destructor_name" | "operator_name"
            | "operator_cast" => Some(self.node_text(node)),
            "qualified_identifier" | "template_function" | "template_type" => {
                Some(self.node_text(node))
            }
            "function_declarator"
            | "pointer_declarator"
            | "reference_declarator"
            | "array_declarator"
            | "parenthesized_declarator" => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if let Some(name) = self.extract_declarator_name(child) {
                        return Some(name);
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn extract_parameters(&self, node: Node) -> Vec<Parameter> {
        let mut params = Vec::new();

        if let Some(param_list) = node.child_by_field_name("parameters") {
            let mut cursor = param_list.walk();
            for child in param_list.children(&mut cursor) {
                if child.kind() == "parameter_declaration" {
                    let param_type = self.extract_param_type(child);
                    let param_name = self.extract_param_name(child);

                    let mut param = Parameter::new(param_name);
                    param = param.with_type(param_type);
                    params.push(param);
                }
            }
        }

        params
    }

    fn extract_param_type(&self, node: Node) -> String {
        if let Some(type_node) = node.child_by_field_name("type") {
            return self.node_text(type_node);
        }

        let mut cursor = node.walk();
        let mut type_parts = Vec::new();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "primitive_type"
                | "type_identifier"
                | "sized_type_specifier"
                | "template_type"
                | "qualified_identifier" => {
                    type_parts.push(self.node_text(child));
                }
                _ => {}
            }
        }

        if type_parts.is_empty() {
            "void".to_string()
        } else {
            type_parts.join(" ")
        }
    }

    fn extract_param_name(&self, node: Node) -> String {
        if let Some(decl) = node.child_by_field_name("declarator") {
            if let Some(name) = self.extract_declarator_name(decl) {
                return name;
            }
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "identifier" {
                return self.node_text(child);
            }
        }

        String::new()
    }

    fn extract_return_type(&self, node: Node) -> Option<String> {
        if let Some(type_node) = node.child_by_field_name("type") {
            let type_str = self.node_text(type_node);
            if type_str != "void" {
                return Some(type_str);
            }
            return None;
        }

        let mut cursor = node.walk();
        let mut type_parts = Vec::new();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "primitive_type"
                | "type_identifier"
                | "sized_type_specifier"
                | "template_type"
                | "qualified_identifier" => {
                    type_parts.push(self.node_text(child));
                }
                "function_declarator" | "pointer_declarator" => break,
                _ => {}
            }
        }

        if type_parts.is_empty() || type_parts == vec!["void"] {
            None
        } else {
            Some(type_parts.join(" "))
        }
    }

    fn extract_base_classes(
        &mut self,
        node: Node,
        class_name: &str,
        base_classes: &mut Vec<String>,
    ) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "base_class_clause" {
                self.extract_base_class_items(child, class_name, base_classes);
            }
        }
    }

    fn extract_base_class_items(
        &mut self,
        node: Node,
        class_name: &str,
        base_classes: &mut Vec<String>,
    ) {
        let mut cursor = node.walk();
        let mut order = 0;
        for child in node.children(&mut cursor) {
            // tree-sitter-cpp 0.22 may use type_identifier directly or base_class_specifier
            match child.kind() {
                "base_class_specifier" => {
                    if let Some(type_name) = self.extract_base_type_name(child) {
                        base_classes.push(type_name.clone());
                        self.inheritance.push(InheritanceRelation {
                            child: class_name.to_string(),
                            parent: type_name,
                            order,
                        });
                        order += 1;
                    }
                }
                "type_identifier" | "qualified_identifier" | "template_type" => {
                    let type_name = self.node_text(child);
                    base_classes.push(type_name.clone());
                    self.inheritance.push(InheritanceRelation {
                        child: class_name.to_string(),
                        parent: type_name,
                        order,
                    });
                    order += 1;
                }
                _ => {}
            }
        }
    }

    fn extract_base_type_name(&self, node: Node) -> Option<String> {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "type_identifier" | "qualified_identifier" | "template_type" => {
                    return Some(self.node_text(child));
                }
                _ => {}
            }
        }
        None
    }

    fn extract_template_params_from_parent(&self, node: Node) -> Vec<String> {
        if let Some(parent) = node.parent() {
            if parent.kind() == "template_declaration" {
                return self.extract_template_params(parent);
            }
        }
        Vec::new()
    }

    fn extract_template_params(&self, node: Node) -> Vec<String> {
        let mut params = Vec::new();

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "template_parameter_list" {
                let mut param_cursor = child.walk();
                for param in child.children(&mut param_cursor) {
                    if param.kind() == "type_parameter_declaration" {
                        if let Some(name) = param.child_by_field_name("name") {
                            params.push(self.node_text(name));
                        } else {
                            let mut inner_cursor = param.walk();
                            for inner in param.children(&mut inner_cursor) {
                                if inner.kind() == "type_identifier" {
                                    params.push(self.node_text(inner));
                                }
                            }
                        }
                    }
                }
            }
        }

        params
    }

    fn is_abstract_class(&self, node: Node) -> bool {
        if let Some(body) = node.child_by_field_name("body") {
            let source = self.node_text(body);
            return source.contains("= 0");
        }
        false
    }

    fn is_enum_class(&self, node: Node) -> bool {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "class" {
                return true;
            }
        }
        false
    }

    fn has_storage_class(&self, node: Node, storage_class: &str) -> bool {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "storage_class_specifier" && self.node_text(child) == storage_class {
                return true;
            }
        }
        false
    }

    fn has_specifier(&self, node: Node, specifier: &str) -> bool {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "virtual" && specifier == "virtual" {
                return true;
            }
            if child.kind() == "function_specifier" && self.node_text(child) == specifier {
                return true;
            }
        }
        false
    }

    /// Check if a function is a C++20 coroutine by looking for co_await/co_return/co_yield
    fn is_coroutine(&self, node: Node) -> bool {
        // Check return type for coroutine-related types
        if let Some(ret) = self.extract_return_type(node) {
            let ret_lower = ret.to_lowercase();
            if ret_lower.contains("coroutine_handle")
                || ret_lower.contains("task")
                || ret_lower.contains("generator")
                || ret_lower.contains("future")
                || ret_lower.contains("lazy")
            {
                return true;
            }
        }

        // Check function body for coroutine keywords
        if let Some(body) = node.child_by_field_name("body") {
            return self.has_coroutine_keyword(body);
        }
        false
    }

    /// Recursively check for co_await, co_return, co_yield in a node
    fn has_coroutine_keyword(&self, node: Node) -> bool {
        let kind = node.kind();
        if kind == "co_await_expression"
            || kind == "co_return_statement"
            || kind == "co_yield_expression"
        {
            return true;
        }

        // Also check text for keywords (some tree-sitter versions may not have dedicated nodes)
        if kind == "identifier" || kind == "expression_statement" {
            let text = self.node_text(node);
            if text == "co_await" || text == "co_return" || text == "co_yield" {
                return true;
            }
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if self.has_coroutine_keyword(child) {
                return true;
            }
        }
        false
    }

    fn is_const_method(&self, declarator: Node) -> bool {
        let mut cursor = declarator.walk();
        for child in declarator.children(&mut cursor) {
            if child.kind() == "type_qualifier" && self.node_text(child) == "const" {
                return true;
            }
        }
        false
    }

    fn extract_visibility(&self, mut node: Node) -> String {
        while let Some(parent) = node.parent() {
            if parent.kind() == "field_declaration_list" {
                while let Some(prev) = node.prev_named_sibling() {
                    if prev.kind() == "access_specifier" {
                        return self.node_text(prev).trim_end_matches(':').to_string();
                    }
                    node = prev;
                }
                return match parent.parent().map(|n| n.kind()) {
                    Some("struct_specifier" | "union_specifier") => "public",
                    _ => "private",
                }.to_string();
            }
            node = parent;
        }
        "private".to_string()
    }

    fn extract_doc_comment(&self, node: Node) -> Option<String> {
        if let Some(prev) = node.prev_sibling() {
            if prev.kind() == "comment" {
                let text = self.node_text(prev);
                if text.starts_with("///") || text.starts_with("/**") {
                    return Some(text);
                }
            }
        }
        None
    }

    /// `name` declared at byte `at`: in its class, else in its namespace (the lexical one when
    /// the parse has errors).
    fn qualify_name(&self, name: &str, at: usize) -> String {
        let namespace = match self.lexical {
            Some(lexical) => lexical.at(at).to_owned(),
            None => self.current_namespace.join("::"),
        };
        if name.starts_with("::") {
            name.trim_start_matches("::").to_string()
        } else if let Some(class) = &self.current_class {
            format!("{class}::{name}")
        } else if namespace.is_empty() {
            name.to_string()
        } else {
            format!("{namespace}::{name}")
        }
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
            }
            "else_clause" => {
                builder.add_branch();
            }
            "for_statement" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "for_range_loop" => {
                // C++ range-based for: for (auto x : container)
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
            "switch_statement" => {
                builder.enter_scope();
            }
            "case_statement" => {
                builder.add_branch();
            }
            "default_statement" => {
                builder.add_branch();
            }
            "conditional_expression" => {
                // Ternary operator ?:
                builder.add_branch();
            }
            "catch_clause" => {
                builder.add_exception_handler();
            }
            "binary_expression" => {
                // Check for && and ||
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

        // Exit scope for control structures that entered one
        match node.kind() {
            "if_statement" | "for_statement" | "for_range_loop" | "while_statement"
            | "do_statement" | "switch_statement" => {
                builder.exit_scope();
            }
            _ => {}
        }
    }
}

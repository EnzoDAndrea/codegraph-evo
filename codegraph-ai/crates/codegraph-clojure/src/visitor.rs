// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Detects ^:private metadata on definitions and removes the
//   ns-clause and import parsing now done by the imports module.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST visitor for extracting Clojure entities

use codegraph_parser_api::{
    truncate_body_prefix, CallRelation, ClassEntity, ComplexityBuilder, FunctionEntity, Parameter,
};
use tree_sitter::Node;

pub(crate) struct ClojureVisitor<'a> {
    pub source: &'a [u8],
    pub functions: Vec<FunctionEntity>,
    pub classes: Vec<ClassEntity>,
    pub calls: Vec<CallRelation>,
    current_function: Option<String>,
    current_namespace: Option<String>,
}

impl<'a> ClojureVisitor<'a> {
    pub fn new(source: &'a [u8]) -> Self {
        Self {
            source,
            functions: Vec::new(),
            classes: Vec::new(),
            calls: Vec::new(),
            current_function: None,
            current_namespace: None,
        }
    }

    fn node_text(&self, node: Node) -> String {
        if node.kind() == "sym_lit" {
            let mut cursor = node.walk();
            let start = node
                .named_children(&mut cursor)
                .find(|child| !matches!(child.kind(), "meta_lit" | "old_meta_lit"))
                .map(|child| child.start_byte())
                .unwrap_or(node.start_byte());
            return String::from_utf8_lossy(&self.source[start..node.end_byte()]).into_owned();
        }
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    pub fn visit_node(&mut self, node: Node) {
        // Clojure AST is S-expression based.
        // Top-level forms are "list_lit" nodes.
        // We inspect the first symbol child to determine form type.
        match node.kind() {
            "quoting_lit" | "syn_quoting_lit" | "var_quoting_lit" | "dis_expr" => {}
            "source_file" => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.visit_node(child);
                }
            }
            "list_lit" => {
                self.visit_list(node);
            }
            _ => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.visit_node(child);
                }
            }
        }
    }

    fn visit_list(&mut self, node: Node) {
        // Get the first symbol/keyword child to identify the form
        let first_sym = self.first_sym(node);

        match first_sym.as_deref() {
            Some("quote") | Some("comment") => {}
            Some("defn") | Some("defn-") => {
                self.visit_defn(node, first_sym.as_deref() == Some("defn-"));
            }
            Some("defprotocol") | Some("defrecord") | Some("deftype") => {
                self.visit_deftype(node, first_sym.as_deref().unwrap_or("defprotocol"));
            }
            Some("ns") => {
                self.visit_ns(node);
            }
            _ => {
                // Descend into other lists looking for nested forms
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if child.kind() == "list_lit" {
                        self.visit_list(child);
                    }
                }
            }
        }
    }

    /// Return the text of the first sym_lit child of a list node
    fn first_sym(&self, node: Node) -> Option<String> {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "sym_lit" {
                return Some(self.node_text(child));
            }
        }
        None
    }

    fn visit_defn(&mut self, node: Node, mut is_private: bool) {
        // (defn name doc? [params] body...)
        // (defn- name doc? [params] body...)
        // Children (sym_lit): defn/defn- then name
        // Then optionally a str_lit (docstring), then vec_lit (params), then body forms

        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();

        // Find name: second sym_lit
        let mut sym_seen = 0usize;
        let mut name = String::new();
        let mut params_node: Option<Node> = None;
        let mut body_start_idx: Option<usize> = None;
        let mut doc_comment: Option<String> = None;

        for (i, child) in children.iter().enumerate() {
            match child.kind() {
                "sym_lit" => {
                    sym_seen += 1;
                    if sym_seen == 2 {
                        name = self.node_text(*child);
                        let mut metadata = child.walk();
                        is_private |= child.named_children(&mut metadata).any(|meta| {
                            if meta.kind() != "meta_lit" {
                                return false;
                            }
                            let raw = meta.utf8_text(self.source).unwrap_or("");
                            if raw == "^:private" {
                                return true;
                            }
                            let mut values = meta.walk();
                            meta.named_children(&mut values)
                                .collect::<Vec<_>>()
                                .into_iter()
                                .any(|value| {
                                    if value.kind() != "map_lit" {
                                        return false;
                                    }
                                    let mut pairs = value.walk();
                                    let entries: Vec<_> =
                                        value.named_children(&mut pairs).collect();
                                    entries.chunks(2).any(|pair| {
                                        pair.len() == 2
                                            && self.node_text(pair[0]) == ":private"
                                            && self.node_text(pair[1]) == "true"
                                    })
                                })
                        });
                    }
                }
                "str_lit" if sym_seen >= 2 && doc_comment.is_none() => {
                    doc_comment = Some(self.node_text(*child));
                }
                "vec_lit" if sym_seen >= 2 && params_node.is_none() => {
                    params_node = Some(*child);
                    body_start_idx = Some(i + 1);
                }
                _ => {}
            }
        }

        if name.is_empty() {
            return;
        }

        let parameters = params_node
            .map(|p| self.extract_params_from_vec(p))
            .unwrap_or_default();

        let parameter_signature = params_node.map(|p| self.node_text(p)).unwrap_or_else(|| {
            children
                .iter()
                .filter_map(|arity| {
                    if arity.kind() != "list_lit" {
                        return None;
                    }
                    let mut cursor = arity.walk();
                    let vector = arity
                        .named_children(&mut cursor)
                        .find(|n| n.kind() == "vec_lit");
                    vector.map(|vector| format!("({})", self.node_text(vector)))
                })
                .collect::<Vec<_>>()
                .join(" ")
        });
        let signature = format!(
            "({} {} {})",
            if is_private { "defn-" } else { "defn" },
            name,
            parameter_signature
        );

        let body_prefix = body_start_idx.and_then(|start| {
            children[start..]
                .iter()
                .find(|c| !matches!(c.kind(), "comment"))
                .and_then(|n| n.utf8_text(self.source).ok())
                .filter(|t| !t.is_empty())
                .map(|t| truncate_body_prefix(t).to_string())
        });

        let complexity = params_node.map(|_| {
            let mut builder = ComplexityBuilder::new();
            // Calculate complexity from body forms
            if let Some(start) = body_start_idx {
                for child in &children[start..] {
                    self.visit_for_complexity(*child, &mut builder);
                }
            }
            builder.build()
        });

        let func = FunctionEntity {
            name: name.clone(),
            signature,
            visibility: if is_private { "private" } else { "public" }.to_string(),
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_async: false,
            is_test: name.ends_with("-test") || name.starts_with("test-"),
            is_static: false,
            is_abstract: false,
            parameters,
            return_type: None,
            doc_comment,
            attributes: Vec::new(),
            parent_class: self.current_namespace.clone(),
            complexity,
            body_prefix,
        };

        self.functions.push(func);

        // Scan body for calls
        let previous_function = self.current_function.take();
        self.current_function = Some(name);
        if let Some(start) = body_start_idx {
            for child in &children[start..] {
                self.visit_for_calls(*child);
            }
        }
        self.current_function = previous_function;
    }

    fn visit_deftype(&mut self, node: Node, kind: &str) {
        // (defprotocol Name methods...)
        // (defrecord Name [fields] protocols...)
        // (deftype Name [fields] protocols...)
        let mut cursor = node.walk();
        let mut sym_seen = 0usize;
        let mut name = String::new();

        for child in node.children(&mut cursor) {
            if child.kind() == "sym_lit" {
                sym_seen += 1;
                if sym_seen == 2 {
                    name = self.node_text(child);
                    break;
                }
            }
        }

        if name.is_empty() {
            return;
        }

        let class = ClassEntity {
            name: name.clone(),
            visibility: "public".to_string(),
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_abstract: kind == "defprotocol",
            is_interface: kind == "defprotocol",
            base_classes: Vec::new(),
            implemented_traits: Vec::new(),
            methods: Vec::new(),
            fields: Vec::new(),
            doc_comment: None,
            attributes: vec![kind.to_string()],
            type_parameters: Vec::new(),
            body_prefix: None,
        };

        self.classes.push(class);
    }

    fn visit_ns(&mut self, node: Node) {
        // (ns my.namespace (:require [...]) (:use [...]) (:import [...]))
        let mut cursor = node.walk();
        let mut sym_seen = 0usize;
        let mut ns_name = String::new();

        for child in node.children(&mut cursor) {
            match child.kind() {
                "sym_lit" => {
                    sym_seen += 1;
                    if sym_seen == 2 {
                        ns_name = self.node_text(child);
                        self.current_namespace = Some(ns_name.clone());
                    }
                }
                _ => {}
            }
        }

        if !ns_name.is_empty() {
            self.current_namespace = Some(ns_name);
        }
    }

    fn extract_params_from_vec(&self, node: Node) -> Vec<Parameter> {
        let mut params = Vec::new();
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "sym_lit" {
                let name = self.node_text(child);
                if name != "&" {
                    params.push(Parameter::new(name));
                }
            }
        }
        params
    }

    fn visit_for_calls(&mut self, node: Node) {
        if node.kind() == "list_lit" {
            // First sym_lit is the callee
            if let Some(callee) = self.first_sym(node) {
                if let Some(ref caller) = self.current_function.clone() {
                    if !callee.is_empty()
                        && callee != "defn"
                        && callee != "defn-"
                        && callee != "let"
                        && callee != "if"
                        && callee != "when"
                        && callee != "cond"
                        && callee != "do"
                        && callee != "fn"
                    {
                        self.calls.push(CallRelation {
                            caller: caller.clone(),
                            callee,
                            call_site_line: node.start_position().row + 1,
                            is_direct: true,
                            struct_type: None,
                            field_name: None,
                        });
                    }
                }
            }
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit_for_calls(child);
        }
    }

    fn visit_for_complexity(&self, node: Node, builder: &mut ComplexityBuilder) {
        if node.kind() == "list_lit" {
            if let Some(sym) = self.first_sym(node) {
                match sym.as_str() {
                    "if" | "if-not" | "if-let" | "if-some" | "when" | "when-not" | "when-let"
                    | "when-some" | "cond" | "condp" | "case" => {
                        builder.add_branch();
                        builder.enter_scope();
                    }
                    "loop" | "recur" | "doseq" | "dotimes" | "doall" | "dorun" | "for" => {
                        builder.add_loop();
                        builder.enter_scope();
                    }
                    "and" | "or" => {
                        builder.add_logical_operator();
                    }
                    "try" | "catch" | "finally" => {
                        builder.add_exception_handler();
                    }
                    _ => {}
                }
            }
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit_for_complexity(child, builder);
        }

        if node.kind() == "list_lit" {
            if let Some(sym) = self.first_sym(node) {
                match sym.as_str() {
                    "if" | "if-not" | "if-let" | "if-some" | "when" | "when-not" | "when-let"
                    | "when-some" | "cond" | "condp" | "case" => {
                        builder.exit_scope();
                    }
                    "loop" | "recur" | "doseq" | "dotimes" | "doall" | "dorun" | "for" => {
                        builder.exit_scope();
                    }
                    _ => {}
                }
            }
        }
    }
}

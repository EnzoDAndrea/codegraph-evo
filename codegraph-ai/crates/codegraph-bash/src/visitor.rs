// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds child-traversal and event-recording helpers so the visitor
//   collects evidence about commands.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST visitor for extracting Bash entities

use codegraph_parser_api::{
    truncate_body_prefix, CallRelation, ComplexityBuilder, ComplexityMetrics, FunctionEntity,
    ImportRelation,
};
use tree_sitter::Node;

pub(crate) struct BashVisitor<'a> {
    pub source: &'a [u8],
    pub functions: Vec<FunctionEntity>,
    pub imports: Vec<ImportRelation>,
    pub calls: Vec<CallRelation>,
    pub evidence: crate::evidence::Evidence,
    current_function: Option<String>,
    current_function_index: Option<usize>,
    script_index: Option<usize>,
    around: crate::evidence::Around,
}

impl<'a> BashVisitor<'a> {
    pub fn new(source: &'a [u8]) -> Self {
        Self {
            source,
            functions: Vec::new(),
            imports: Vec::new(),
            calls: Vec::new(),
            evidence: crate::evidence::Evidence::default(),
            current_function: None,
            current_function_index: None,
            script_index: None,
            around: Default::default(),
        }
    }

    fn node_text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    pub fn visit_node(&mut self, node: Node) {
        match node.kind() {
            "function_definition" => {
                self.visit_function_definition(node);
                return;
            }
            "command" | "unset_command" | "declaration_command" => {
                self.visit_command(node);
            }
            _ => {}
        }

        self.each_child(node, Self::visit_node);
    }

    /// Visits the children, each with what is around it.
    fn each_child(&mut self, node: Node, mut visit: impl FnMut(&mut Self, Node)) {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        for (i, child) in children.iter().enumerate() {
            let inside = self.around.child(node, &children, i, self.current_function_index.is_some());
            let outside = std::mem::replace(&mut self.around, inside);
            visit(self, *child);
            self.around = outside;
        }
    }

    fn visit_function_definition(&mut self, node: Node) {
        // Bash function_definition has a "name" field
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_default();

        if name.is_empty() {
            return;
        }

        let signature = self
            .node_text(node)
            .lines()
            .next()
            .unwrap_or("")
            .to_string();

        let doc_comment = self.extract_doc_comment(node);

        let body_node = node.child_by_field_name("body");

        let body_prefix = body_node
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t).to_string());

        let complexity = body_node.map(|body| self.calculate_complexity(body));

        let func = FunctionEntity {
            name: name.clone(),
            signature,
            visibility: "public".to_string(),
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_async: false,
            is_test: false,
            is_static: false,
            is_abstract: false,
            parameters: Vec::new(), // Bash uses positional params $1, $2 — not declared in signature
            return_type: None,
            doc_comment,
            attributes: Vec::new(),
            parent_class: None,
            complexity,
            body_prefix,
        };

        let index = self.functions.len();
        self.functions.push(func);
        self.evidence.functions.push(crate::evidence::Declaration {
            start: node.start_byte(),
            end: node.end_byte(),
            top_level: node.parent().is_some_and(|p| p.kind() == "program"),
            parent: self.current_function_index,
            script: false,
        });

        let previous_function = self.current_function.take();
        self.current_function = Some(name);
        let previous_index = self.current_function_index.replace(index);
        let outside = std::mem::take(&mut self.around);

        if let Some(body) = node.child_by_field_name("body") {
            if matches!(
                body.kind(),
                "command" | "unset_command" | "declaration_command"
            ) {
                self.visit_command(body);
            }
            self.visit_body_for_calls(body);
        }

        self.current_function = previous_function;
        self.current_function_index = previous_index;
        self.around = outside;
    }

    fn visit_command(&mut self, node: Node) {
        // The "name" field of a command is a command_name node; get its text
        let cmd_name = crate::evidence::command_name(node, self.source);
        if cmd_name.is_empty() {
            return;
        }
        if matches!(
            cmd_name.as_str(),
            "source" | "." | "eval" | "unset" | "alias" | "enable"
        ) {
            self.evidence.binding_mutation = true;
            self.record_event(node, &cmd_name);
        }
        let owner = if let Some(index) = self.current_function_index {
            index
        } else {
            match self.script_index {
                Some(index) => index,
                None => {
                    let index = self.functions.len();
                    let lines = self.source.split(|b| *b == b'\n').count();
                    let mut scope = FunctionEntity::new("<script>", 1, lines);
                    scope.signature = "Bash script execution scope".to_owned();
                    scope.visibility = "internal".to_owned();
                    scope.body_prefix = Some(
                        truncate_body_prefix(std::str::from_utf8(self.source).unwrap_or_default())
                            .to_owned(),
                    );
                    self.functions.push(scope);
                    self.evidence.functions.push(crate::evidence::Declaration {
                        start: 0,
                        end: self.source.len(),
                        top_level: false,
                        parent: None,
                        script: true,
                    });
                    self.script_index = Some(index);
                    index
                }
            }
        };
        let caller = self.functions[owner].name.clone();
        self.calls.push(CallRelation {
            caller,
            callee: cmd_name.clone(),
            call_site_line: node.start_position().row + 1,
            is_direct: true,
            struct_type: None,
            field_name: None,
        });
        self.evidence
            .calls
            .push(crate::evidence::Site::from_node(node, self.source, owner, &self.around.loops));

        // `trap f EXIT` runs f later
        if cmd_name == "trap" {
            if let Some(action) = node.child_by_field_name("argument").filter(|a| a.kind() == "word" && a.named_child_count() == 0) {
                self.evidence.calls.push(crate::evidence::Site::named(action, self.node_text(action), owner, &self.around.loops));
            }
        }

        // Check for source / . (dot) imports
        if cmd_name == "source" || cmd_name == "." {
            // The first named "argument" field holds the file path
            if let Some(arg) = node.child_by_field_name("argument") {
                let imported = self.node_text(arg);
                let imported = imported.trim_matches(|c| c == '"' || c == '\'').to_string();
                if !imported.is_empty() {
                    self.imports.push(ImportRelation {
                        importer: "main".to_string(),
                        imported,
                        symbols: Vec::new(),
                        is_wildcard: false,
                        alias: None,
                    });
                }
            }
            return;
        }
    }

    /// a command that may change the script's bindings, with its position, whether it is
    /// in a function body (floating), the script-level loops around it, the names it touches (`alias n=…`,
    /// `unset [-f|-v] n`), whether its effect is unknown (`eval`, `enable`, expansions in the arguments) and, for
    /// `source`/`.`, the literal path.
    fn record_event(&mut self, node: Node, command: &str) {
        let mut args = Vec::new();
        let mut cursor = node.walk();
        if node.kind() == "command" {
            for child in node.children_by_field_name("argument", &mut cursor) {
                args.push(child);
            }
        } else {
            // `unset_command`/`declaration_command`: the keyword is anonymous, every named child is an argument
            args.extend(node.named_children(&mut cursor));
        }
        let literal = |n: &Node| -> Option<String> {
            let text = n.utf8_text(self.source).ok()?;
            let plain = match n.kind() {
                "word" => !text.contains(['$', '`', '\\', '*', '?', '[', '~']),
                "raw_string" | "variable_name" => true,
                "string" => n.named_child_count() == 0 || (0..n.named_child_count()).all(|i| n.named_child(i).is_some_and(|c| c.kind() == "string_content")),
                _ => false,
            };
            plain.then(|| text.trim_matches(|c| c == '"' || c == '\'').to_owned())
        };
        let mut event = crate::evidence::Event {
            start: node.start_byte(),
            line: node.start_position().row + 1,
            column: node.start_position().column + 1,
            floating: self.current_function_index.is_some(),
            around: self.around.clone(),
            ..Default::default()
        };
        match command {
            "source" | "." => {
                event.source = true;
                event.path = args.first().and_then(literal)
                    .or_else(|| args.first().and_then(|a| a.utf8_text(self.source).ok()).and_then(|t| {
                        crate::evidence::script_relative(t).or_else(|| crate::evidence::variable_relative(t, std::str::from_utf8(self.source).unwrap_or("")))
                    }));
            }
            "eval" | "enable" => event.dynamic = true,
            _ => {
                event.alias = command == "alias";
                for arg in &args {
                    // `alias n='…'`: the name is the literal word before `=`, whatever the value
                    let text = arg.utf8_text(self.source).unwrap_or("");
                    if let Some((name, _)) = text.split_once('=').filter(|_| event.alias) {
                        if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':')) {
                            event.names.push(name.to_owned());
                            continue;
                        }
                    }
                    match literal(arg) {
                        Some(text) if text.starts_with('-') => {}
                        Some(text) => event.names.push(text.split('=').next().unwrap_or("").to_owned()),
                        None => event.dynamic = true,
                    }
                }
            }
        }
        self.evidence.events.push(event);
    }

    fn visit_body_for_calls(&mut self, node: Node) {
        self.each_child(node, |visitor, child| {
            if child.kind() == "function_definition" {
                visitor.visit_function_definition(child);
                return;
            }
            if matches!(
                child.kind(),
                "command" | "unset_command" | "declaration_command"
            ) {
                visitor.visit_command(child);
            }
            visitor.visit_body_for_calls(child);
        });
    }

    fn extract_doc_comment(&self, node: Node) -> Option<String> {
        if let Some(prev) = node.prev_sibling() {
            if prev.kind() == "comment" {
                let text = self.node_text(prev);
                if text.starts_with('#') {
                    return Some(text);
                }
            }
        }
        None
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
            "elif_clause" | "else_clause" => {
                builder.add_branch();
            }
            "for_statement" | "while_statement" | "until_statement" | "c_style_for_statement" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "case_statement" => {
                builder.add_branch();
                builder.enter_scope();
            }
            _ => {}
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit_for_complexity(child, builder);
        }

        match node.kind() {
            "if_statement"
            | "for_statement"
            | "while_statement"
            | "until_statement"
            | "c_style_for_statement"
            | "case_statement" => {
                builder.exit_scope();
            }
            _ => {}
        }
    }
}

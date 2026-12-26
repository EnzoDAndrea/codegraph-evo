// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the visitor to collect nested style entries (rules,
//   at-rules, keyframes, custom properties) with parents and var() references instead of one function per rule set.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST visitor for extracting CSS entities

use codegraph_parser_api::{CallRelation, ImportRelation};
use tree_sitter::Node;

/// a style rule, at-rule
/// with a block, keyframe or custom-property declaration.
pub struct CssEntry {
    pub name: String,
    pub kind: &'static str,
    pub line_start: usize,
    pub line_end: usize,
    pub body_prefix: Option<String>,
    /// Custom properties referenced through `var()` by the rule's own declarations.
    pub var_refs: Vec<String>,
    /// Nearest containing entry; `None` = contained by the file.
    pub parent: Option<usize>,
}

pub(crate) struct CssVisitor<'a> {
    pub source: &'a [u8],
    pub entries: Vec<CssEntry>,
    pub imports: Vec<ImportRelation>,
    pub calls: Vec<CallRelation>,
}

/// Source text without comments, whitespace runs collapsed to one space.
fn collapse(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        out.push(' ');
        rest = rest[start + 2..].find("*/").map_or("", |end| &rest[start + 2 + end + 2..]);
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl<'a> CssVisitor<'a> {
    pub fn new(source: &'a [u8]) -> Self {
        Self {
            source,
            entries: Vec::new(),
            imports: Vec::new(),
            calls: Vec::new(),
        }
    }

    fn node_text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    pub fn visit_node(&mut self, node: Node) {
        self.visit_statement(node, None);
    }

    /// Statements of a stylesheet or of a block.
    fn visit_statement(&mut self, node: Node, parent: Option<usize>) {
        match node.kind() {
            "rule_set" => self.visit_rule(node, parent),
            "import_statement" => self.visit_import_statement(node),
            "media_statement" | "supports_statement" | "at_rule" | "keyframes_statement" => self.visit_at_rule(node, parent),
            "declaration" | "comment" | "js_comment" | "ERROR" => {}
            _ => {
                let mut cursor = node.walk();
                let children: Vec<_> = node.children(&mut cursor).collect();
                for child in children {
                    self.visit_statement(child, parent);
                }
            }
        }
    }

    fn push(&mut self, node: Node, name: String, kind: &'static str, body: Option<Node>, parent: Option<usize>) -> usize {
        self.entries.push(CssEntry {
            name,
            kind,
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            body_prefix: body
                .and_then(|b| b.utf8_text(self.source).ok())
                .filter(|t| !t.is_empty())
                .map(|t| codegraph_parser_api::truncate_body_prefix(t).to_string()),
            var_refs: Vec::new(),
            parent,
        });
        self.entries.len() - 1
    }

    /// Text from the start of `node` up to (excluding) its first `kind` child.
    fn prelude(&self, node: Node, until: &[&str]) -> String {
        let mut cursor = node.walk();
        let end = node.children(&mut cursor).find(|c| until.contains(&c.kind())).map_or(node.end_byte(), |b| b.start_byte());
        collapse(std::str::from_utf8(&self.source[node.start_byte()..end]).unwrap_or(""))
    }

    fn visit_rule(&mut self, node: Node, parent: Option<usize>) {
        let name = self.prelude(node, &["block"]);
        if name.is_empty() {
            return;
        }
        let mut cursor = node.walk();
        let block = node.children(&mut cursor).find(|c| c.kind() == "block");
        let index = self.push(node, name, "style_rule", block, parent);
        if let Some(block) = block {
            self.visit_block(block, index);
        }
    }

    fn visit_at_rule(&mut self, node: Node, parent: Option<usize>) {
        let mut cursor = node.walk();
        let block = node.children(&mut cursor).find(|c| matches!(c.kind(), "block" | "keyframe_block_list"));
        let Some(block) = block else { return }; // statement at-rules (`@charset …;`) have no block
        let name = self.prelude(node, &["block", "keyframe_block_list"]);
        let index = self.push(node, name, "at_rule", Some(block), parent);
        if block.kind() == "keyframe_block_list" {
            let mut cursor = block.walk();
            let frames: Vec<_> = block.children(&mut cursor).filter(|c| c.kind() == "keyframe_block").collect();
            for frame in frames {
                let name = self.prelude(frame, &["block"]);
                let mut cursor = frame.walk();
                let body = frame.children(&mut cursor).find(|c| c.kind() == "block");
                let frame_index = self.push(frame, name, "keyframe", body, Some(index));
                if let Some(body) = body {
                    self.visit_block(body, frame_index);
                }
            }
        } else {
            self.visit_block(block, index);
        }
    }

    /// Declarations (custom properties, `var()` uses) and nested statements.
    fn visit_block(&mut self, block: Node, owner: usize) {
        let mut cursor = block.walk();
        let children: Vec<_> = block.children(&mut cursor).collect();
        for child in children {
            if child.kind() == "declaration" {
                let mut cursor = child.walk();
                let property = child.children(&mut cursor).find(|c| c.kind() == "property_name").map(|p| self.node_text(p));
                if let Some(property) = property.filter(|p| p.starts_with("--")) {
                    self.push(child, property, "custom_property", None, Some(owner));
                }
                self.collect_var_refs(child, owner);
            } else {
                self.visit_statement(child, Some(owner));
            }
        }
    }

    fn collect_var_refs(&mut self, node: Node, owner: usize) {
        if node.kind() == "call_expression" {
            let mut cursor = node.walk();
            let children: Vec<_> = node.children(&mut cursor).collect();
            let is_var = children.iter().any(|c| c.kind() == "function_name" && self.node_text(*c) == "var");
            if is_var {
                let first = children
                    .iter()
                    .find(|c| c.kind() == "arguments")
                    .and_then(|a| a.named_child(0))
                    .map(|v| self.node_text(v))
                    .filter(|v| v.starts_with("--"));
                if let Some(name) = first {
                    if !self.entries[owner].var_refs.contains(&name) {
                        self.entries[owner].var_refs.push(name);
                    }
                }
            }
        }
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        for child in children {
            self.collect_var_refs(child, owner);
        }
    }

    fn visit_import_statement(&mut self, node: Node) {
        // import_statement children: @import, then either string_value or call_expression
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        drop(cursor);

        for child in &children {
            match child.kind() {
                "string_value" => {
                    // @import "path.css" — get the string_content child
                    if let Some(path) = self.extract_string_content(*child) {
                        self.push_import(path);
                    }
                    return;
                }
                "call_expression" => {
                    // @import url("path.css")
                    if let Some(path) = self.extract_url_path(*child) {
                        self.push_import(path);
                    }
                    return;
                }
                _ => {}
            }
        }
    }

    /// Extract the text from a `string_value` node's `string_content` child.
    fn extract_string_content(&self, node: Node) -> Option<String> {
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        drop(cursor);

        for child in &children {
            if child.kind() == "string_content" {
                let text = self.node_text(*child);
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }

        // Fallback: strip outer quotes from the full string_value text
        let raw = self.node_text(node);
        let trimmed = raw.trim().trim_matches('"').trim_matches('\'').to_string();
        if !trimmed.is_empty() {
            Some(trimmed)
        } else {
            None
        }
    }

    /// Extract the path from a `call_expression` that is `url(...)`.
    fn extract_url_path(&self, node: Node) -> Option<String> {
        // call_expression → arguments → string_value → string_content
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        drop(cursor);

        for child in &children {
            if child.kind() == "arguments" {
                let mut arg_cursor = child.walk();
                let args: Vec<_> = child.children(&mut arg_cursor).collect();
                drop(arg_cursor);

                for arg in &args {
                    if arg.kind() == "string_value" {
                        return self.extract_string_content(*arg);
                    }
                }
            }
        }
        None
    }

    fn push_import(&mut self, path: String) {
        self.imports.push(ImportRelation {
            importer: "main".to_string(),
            imported: path,
            symbols: Vec::new(),
            is_wildcard: false,
            alias: None,
        });
    }
}

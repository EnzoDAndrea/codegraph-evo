// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Collects every mapping pair at any depth with qualified names,
//   anchors and parents, and alias references, instead of function entities.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST visitor for extracting YAML entities
//!
//! every mapping
//! pair at any depth is one entity named by its qualified path; aliases
//! reference the pair whose value carries the most recent preceding anchor.

use codegraph_parser_api::truncate_body_prefix;
use std::collections::HashMap;
use tree_sitter::Node;

/// One key/value pair (`block_mapping_pair` or `flow_pair`).
pub(crate) struct YamlPair {
    pub name: String,
    pub key: String,
    pub key_kind: Option<&'static str>,
    pub signature: String,
    pub body_prefix: Option<String>,
    pub line_start: usize,
    pub line_end: usize,
    pub value_kind: &'static str,
    pub anchor: Option<String>,
    pub document: usize,
    /// Nearest enclosing pair; `None` = contained by the file.
    pub parent: Option<usize>,
    pub unresolved_aliases: Vec<String>,
}

/// Alias site resolved to the pair owning the anchor.
pub(crate) struct YamlReference {
    pub source: usize,
    pub target: usize,
    pub alias: String,
    pub line: usize,
}

pub(crate) struct YamlVisitor<'a> {
    pub source: &'a [u8],
    pub pairs: Vec<YamlPair>,
    pub references: Vec<YamlReference>,
    line_starts: Vec<usize>,
    document: usize,
    /// Anchor name -> owning pair (`None`: anchor on an item, root or key).
    anchors: HashMap<String, Option<usize>>,
}

const SCALARS: &[&str] = &["plain_scalar", "double_quote_scalar", "single_quote_scalar", "block_scalar"];

impl<'a> YamlVisitor<'a> {
    pub fn new(source: &'a [u8]) -> Self {
        let mut line_starts = vec![0];
        line_starts.extend(source.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1));
        Self {
            source,
            pairs: Vec::new(),
            references: Vec::new(),
            line_starts,
            document: 0,
            anchors: HashMap::new(),
        }
    }

    fn node_text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    /// Visit the root stream: documents are numbered and prefixed `$N` only
    /// when the stream has more than one.
    pub fn visit_node(&mut self, root: Node) {
        let mut cursor = root.walk();
        let documents: Vec<Node> = root.children(&mut cursor).filter(|c| c.kind() == "document").collect();
        let multiple = documents.len() > 1;
        for (index, document) in documents.into_iter().enumerate() {
            self.document = index;
            self.anchors.clear();
            let prefix = if multiple { format!("${index}") } else { String::new() };
            let mut cursor = document.walk();
            for child in document.children(&mut cursor) {
                self.walk(child, &prefix, None, None);
            }
        }
    }

    /// `parent`: nearest enclosing pair; `owner`: pair whose value is `node`.
    fn walk(&mut self, node: Node, path: &str, parent: Option<usize>, owner: Option<usize>) {
        match node.kind() {
            "block_node" | "flow_node" => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    match child.kind() {
                        "anchor" => {
                            let name = self.child_text(child, "anchor_name");
                            self.anchors.insert(name, owner);
                        }
                        "tag" | "comment" => {}
                        _ => self.walk(child, path, parent, owner),
                    }
                }
            }
            "alias" => self.alias(node, parent),
            "block_mapping" | "flow_mapping" => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if matches!(child.kind(), "block_mapping_pair" | "flow_pair") {
                        self.visit_pair(child, path, parent);
                    }
                }
            }
            "block_sequence" => {
                let mut cursor = node.walk();
                let items: Vec<Node> = node.children(&mut cursor).filter(|c| c.kind() == "block_sequence_item").collect();
                for (index, item) in items.into_iter().enumerate() {
                    let item_path = format!("{path}[{index}]");
                    let mut cursor = item.walk();
                    for child in item.children(&mut cursor) {
                        self.walk(child, &item_path, parent, None);
                    }
                }
            }
            "flow_sequence" => {
                let mut cursor = node.walk();
                let items: Vec<Node> = node
                    .children(&mut cursor)
                    .filter(|c| c.is_named() && c.kind() != "comment")
                    .collect();
                for (index, item) in items.into_iter().enumerate() {
                    let item_path = format!("{path}[{index}]");
                    if item.kind() == "flow_pair" {
                        // Implicit single-pair mapping inside a flow sequence.
                        self.visit_pair(item, &item_path, parent);
                    } else {
                        self.walk(item, &item_path, parent, None);
                    }
                }
            }
            // Scalars hold no pairs; ERROR subtrees are skipped.
            _ => {}
        }
    }

    fn visit_pair(&mut self, node: Node, base: &str, parent: Option<usize>) {
        let key = node.child_by_field_name("key");
        let value = node.child_by_field_name("value");
        let key_content = key.and_then(|k| self.content(k));
        let (key_text, key_kind) = match key_content {
            None => (String::new(), Some("empty")),
            Some(content) if matches!(content.kind(), "plain_scalar" | "double_quote_scalar" | "single_quote_scalar") => {
                (self.scalar_value(content), None)
            }
            Some(content) if content.kind() == "alias" => (self.node_text(content), Some("alias")),
            Some(content) => (self.node_text(content), Some("complex")),
        };
        let name = join_key(base, &key_text, key_kind.is_none());

        let value_content = value.and_then(|v| self.content(v));
        let value_kind = match value_content.map(|c| c.kind()) {
            None => "null",
            Some("block_mapping" | "flow_mapping") => "mapping",
            Some("block_sequence" | "flow_sequence") => "sequence",
            Some("block_scalar") => "block_scalar",
            Some("alias") => "alias",
            Some(_) => "scalar",
        };
        let anchor = value.and_then(|v| self.direct_child(v, "anchor")).map(|a| self.child_text(a, "anchor_name"));
        let body_prefix = value
            .map(|v| self.node_text(v))
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(&t).to_string());
        let signature = match body_prefix {
            Some(ref body) => format!("{key_text}: {}", body.lines().next().unwrap_or("")),
            None => key_text.clone(),
        };

        let index = self.pairs.len();
        self.pairs.push(YamlPair {
            name: name.clone(),
            key: key_text,
            key_kind,
            signature,
            body_prefix,
            line_start: node.start_position().row + 1,
            line_end: self.content_end_line(node).unwrap_or(node.start_position().row + 1),
            value_kind,
            anchor,
            document: self.document,
            parent,
            unresolved_aliases: Vec::new(),
        });

        if let Some(key) = key {
            // Anchors on keys label the key scalar, never a pair.
            if let Some(anchor) = self.direct_child(key, "anchor") {
                let name = self.child_text(anchor, "anchor_name");
                self.anchors.insert(name, None);
            }
            if let Some(content) = key_content.filter(|c| c.kind() == "alias") {
                self.alias(content, Some(index));
            }
        }
        if let Some(value) = value {
            self.walk(value, &name, Some(index), Some(index));
        }
    }

    fn alias(&mut self, node: Node, source: Option<usize>) {
        let Some(source) = source else { return };
        let alias = self.child_text(node, "alias_name");
        match self.anchors.get(&alias) {
            Some(Some(target)) => self.references.push(YamlReference {
                source,
                target: *target,
                alias,
                line: node.start_position().row + 1,
            }),
            _ => self.pairs[source].unresolved_aliases.push(alias),
        }
    }

    /// Content child of a key/value node, skipping anchor, tag and comments.
    fn content<'t>(&self, node: Node<'t>) -> Option<Node<'t>> {
        if !matches!(node.kind(), "block_node" | "flow_node") {
            return Some(node);
        }
        let mut cursor = node.walk();
        let content = node
            .children(&mut cursor)
            .find(|c| !matches!(c.kind(), "anchor" | "tag" | "comment"));
        content
    }

    fn direct_child<'t>(&self, node: Node<'t>, kind: &str) -> Option<Node<'t>> {
        let mut cursor = node.walk();
        let child = node.children(&mut cursor).find(|c| c.kind() == kind);
        child
    }

    fn child_text(&self, node: Node, kind: &str) -> String {
        self.direct_child(node, kind).map(|n| self.node_text(n)).unwrap_or_default()
    }

    /// Last line holding non-whitespace content of `node`, comments excluded.
    fn content_end_line(&self, node: Node) -> Option<usize> {
        let end = self.content_end_byte(node)?;
        let trimmed = self.source[..end].iter().rposition(|b| !b.is_ascii_whitespace())?;
        Some(self.line_starts.partition_point(|start| *start <= trimmed))
    }

    fn content_end_byte(&self, node: Node) -> Option<usize> {
        if node.kind() == "comment" {
            return None;
        }
        if node.child_count() == 0 || SCALARS.contains(&node.kind()) {
            return Some(node.end_byte());
        }
        let mut cursor = node.walk();
        let end = node.children(&mut cursor).filter_map(|c| self.content_end_byte(c)).max();
        end
    }

    /// Decoded value of a plain or quoted scalar key.
    fn scalar_value(&self, node: Node) -> String {
        let text = self.node_text(node);
        match node.kind() {
            "double_quote_scalar" => unescape_double(fold(&text[1..text.len() - 1]).as_str()),
            "single_quote_scalar" => fold(&text[1..text.len() - 1]).replace("''", "'"),
            _ => fold(&text),
        }
    }
}

/// Append a key segment: plain identifiers after `.`, others as `["…"]`.
fn join_key(base: &str, key: &str, scalar: bool) -> String {
    let plain = scalar
        && key.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || "_/@+-".contains(c));
    if plain {
        if base.is_empty() { key.to_string() } else { format!("{base}.{key}") }
    } else {
        format!("{base}[{}]", json_string(key))
    }
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// YAML line folding for flow scalars: a line break plus surrounding
/// whitespace becomes one space; each further empty line is a newline.
fn fold(text: &str) -> String {
    if !text.contains('\n') {
        return text.to_string();
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = lines[0].trim_end_matches([' ', '\t']).to_string();
    let mut empty = 0;
    for (i, line) in lines[1..].iter().enumerate() {
        let last = i == lines.len() - 2;
        let line = line.trim_start_matches([' ', '\t']);
        let line = if last { line } else { line.trim_end_matches([' ', '\t']) };
        if line.is_empty() && !last {
            empty += 1;
            continue;
        }
        out.push_str(&if empty == 0 { " ".to_string() } else { "\n".repeat(empty) });
        empty = 0;
        out.push_str(line);
    }
    out
}

fn unescape_double(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(e) = chars.next() else { break };
        let hex = |chars: &mut std::str::Chars, n: usize| {
            let digits: String = chars.take(n).collect();
            u32::from_str_radix(&digits, 16).ok().and_then(char::from_u32)
        };
        match e {
            '0' => out.push('\0'),
            'a' => out.push('\x07'),
            'b' => out.push('\x08'),
            't' | '\t' => out.push('\t'),
            'n' => out.push('\n'),
            'v' => out.push('\x0b'),
            'f' => out.push('\x0c'),
            'r' => out.push('\r'),
            'e' => out.push('\x1b'),
            'N' => out.push('\u{85}'),
            '_' => out.push('\u{a0}'),
            'L' => out.push('\u{2028}'),
            'P' => out.push('\u{2029}'),
            'x' => out.extend(hex(&mut chars, 2)),
            'u' => out.extend(hex(&mut chars, 4)),
            'U' => out.extend(hex(&mut chars, 8)),
            other => out.push(other),
        }
    }
    out
}

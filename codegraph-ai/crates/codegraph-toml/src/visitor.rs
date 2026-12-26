// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the visitor to produce TomlEntry records with key
//   paths, nested values and line ranges, and decodes string escapes; adds tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST visitor for extracting TOML entities
//!
//! declared tables,
//! array-of-table elements and every key/value pair at any depth are entities
//! named by their qualified path, contained by the nearest declared table.

use codegraph_parser_api::truncate_body_prefix;
use std::collections::HashMap;
use tree_sitter::Node;

/// One table, array-of-table element or key/value pair.
pub struct TomlEntry {
    pub name: String,
    pub key: String,
    pub signature: String,
    pub body_prefix: Option<String>,
    pub line_start: usize,
    pub line_end: usize,
    pub value_kind: &'static str,
    /// Nearest containing entry; `None` = contained by the file.
    pub parent: Option<usize>,
    /// decoded key path, `None` below an array (of tables or values).
    pub segments: Option<Vec<String>>,
    /// decoded value of a string, or the string items of an array.
    pub strings: Vec<String>,
}

pub struct TomlVisitor<'a> {
    pub source: &'a [u8],
    pub entries: Vec<TomlEntry>,
    line_starts: Vec<usize>,
    /// Declared table/element path → entry.
    tables: HashMap<String, usize>,
    /// Array-of-tables path → number of elements declared so far.
    arrays: HashMap<String, usize>,
}

impl<'a> TomlVisitor<'a> {
    pub fn new(source: &'a [u8]) -> Self {
        let mut line_starts = vec![0];
        line_starts.extend(source.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1));
        Self { source, entries: Vec::new(), line_starts, tables: HashMap::new(), arrays: HashMap::new() }
    }

    fn node_text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    pub fn visit_document(&mut self, node: Node) {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        for child in children {
            match child.kind() {
                "pair" => self.visit_pair(child, "", Some(Vec::new()), None),
                "table" | "table_array_element" => self.visit_table(child),
                _ => {} // comments, ERROR subtrees
            }
        }
        // A table belongs to its nearest declared ancestor even when that ancestor
        // is declared later in the document (`[x.y.z]` before `[x]`).
        for index in 0..self.entries.len() {
            if matches!(self.entries[index].value_kind, "table" | "table_array_element") {
                self.entries[index].parent = self.declared_ancestor(&self.entries[index].name);
            }
        }
    }

    fn visit_table(&mut self, node: Node) {
        let mut cursor = node.walk();
        let Some(key) = node.children(&mut cursor).find(|c| matches!(c.kind(), "bare_key" | "quoted_key" | "dotted_key")) else {
            return;
        };
        let segments = self.key_segments(key);
        // Prefixes that are arrays of tables refer to their last element.
        let mut path = String::new();
        let mut in_array = node.kind() == "table_array_element";
        for (i, segment) in segments.iter().enumerate() {
            path = join_key(&path, segment);
            let last = i + 1 == segments.len();
            if !last || node.kind() == "table" {
                if let Some(count) = self.arrays.get(&path).filter(|c| **c > 0) {
                    if !last {
                        path = format!("{path}[{}]", count - 1);
                        in_array = true;
                    }
                }
            }
        }
        let table_segments = (!in_array).then(|| segments.clone());
        let (name, kind) = if node.kind() == "table_array_element" {
            let count = self.arrays.entry(path.clone()).or_insert(0);
            let name = format!("{path}[{count}]");
            *count += 1;
            (name, "table_array_element")
        } else {
            (path, "table")
        };
        let parent = self.declared_ancestor(&name);
        let key_text = segments.last().cloned().unwrap_or_default();
        let index = self.entries.len();
        self.entries.push(TomlEntry {
            name: name.clone(),
            key: key_text.clone(),
            signature: format!("[{}]", self.node_text(key)),
            body_prefix: None,
            line_start: node.start_position().row + 1,
            line_end: self.content_end_line(node).unwrap_or(node.start_position().row + 1),
            value_kind: kind,
            parent,
            segments: table_segments.clone(),
            strings: Vec::new(),
        });
        self.tables.insert(name.clone(), index);
        let mut cursor = node.walk();
        let pairs: Vec<Node> = node.children(&mut cursor).filter(|c| c.kind() == "pair").collect();
        for pair in pairs {
            self.visit_pair(pair, &name, table_segments.clone(), Some(index));
        }
    }

    /// Longest declared table that is a proper path prefix of `name`.
    fn declared_ancestor(&self, name: &str) -> Option<usize> {
        let mut best: Option<(usize, usize)> = None;
        for (path, index) in &self.tables {
            let is_prefix = name.len() > path.len()
                && name.starts_with(path.as_str())
                && matches!(name.as_bytes()[path.len()], b'.' | b'[');
            if is_prefix && best.is_none_or(|(len, _)| path.len() > len) {
                best = Some((path.len(), *index));
            }
        }
        best.map(|(_, index)| index)
    }

    fn visit_pair(&mut self, node: Node, base: &str, base_segments: Option<Vec<String>>, parent: Option<usize>) {
        let mut cursor = node.walk();
        let Some(key) = node.children(&mut cursor).find(|c| matches!(c.kind(), "bare_key" | "quoted_key" | "dotted_key")) else {
            return;
        };
        let segments = self.key_segments(key);
        let full_segments = base_segments.map(|mut base| {
            base.extend(segments.iter().cloned());
            base
        });
        let name = segments.iter().fold(base.to_string(), |path, segment| join_key(&path, segment));
        // The value follows `=`; a trailing comment on the same line is not it.
        let mut cursor = node.walk();
        let value = node
            .children(&mut cursor)
            .skip_while(|c| c.kind() != "=")
            .skip(1)
            .find(|c| c.is_named() && c.kind() != "comment");
        let value_kind = match value.map(|v| v.kind()) {
            Some("string") => "string",
            Some("integer") => "integer",
            Some("float") => "float",
            Some("boolean") => "boolean",
            Some("offset_date_time" | "local_date_time" | "local_date" | "local_time") => "datetime",
            Some("array") => "array",
            Some("inline_table") => "inline_table",
            _ => "unknown",
        };
        let body_prefix = value.map(|v| self.node_text(v)).filter(|t| !t.is_empty()).map(|t| truncate_body_prefix(&t).to_string());
        let key_text = segments.last().cloned().unwrap_or_default();
        let signature = match body_prefix {
            Some(ref body) => format!("{} = {}", self.node_text(key), body.lines().next().unwrap_or("")),
            None => self.node_text(key),
        };
        let strings = match value {
            Some(v) if v.kind() == "string" => vec![decode_string(&self.node_text(v))],
            Some(v) if v.kind() == "array" => {
                let mut cursor = v.walk();
                let items: Vec<String> =
                    v.named_children(&mut cursor).filter(|c| c.kind() == "string").map(|c| decode_string(&self.node_text(c))).collect();
                items
            }
            _ => Vec::new(),
        };
        let index = self.entries.len();
        self.entries.push(TomlEntry {
            name: name.clone(),
            key: key_text,
            signature,
            body_prefix,
            line_start: node.start_position().row + 1,
            line_end: self.content_end_line(node).unwrap_or(node.start_position().row + 1),
            value_kind,
            parent,
            segments: full_segments.clone(),
            strings,
        });
        if let Some(value) = value {
            self.visit_value(value, &name, full_segments, index);
        }
    }

    fn visit_value(&mut self, value: Node, path: &str, segments: Option<Vec<String>>, owner: usize) {
        match value.kind() {
            "inline_table" => {
                let mut cursor = value.walk();
                let pairs: Vec<Node> = value.children(&mut cursor).filter(|c| c.kind() == "pair").collect();
                for pair in pairs {
                    self.visit_pair(pair, path, segments.clone(), Some(owner));
                }
            }
            "array" => {
                let mut cursor = value.walk();
                let items: Vec<Node> = value.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
                for (i, item) in items.into_iter().enumerate() {
                    self.visit_value(item, &format!("{path}[{i}]"), None, owner);
                }
            }
            _ => {}
        }
    }

    /// Decoded key segments of a bare, quoted or dotted key.
    fn key_segments(&self, key: Node) -> Vec<String> {
        match key.kind() {
            "dotted_key" => {
                let mut cursor = key.walk();
                let parts: Vec<Node> = key.named_children(&mut cursor).collect();
                parts.into_iter().flat_map(|p| self.key_segments(p)).collect()
            }
            "quoted_key" => {
                let text = self.node_text(key);
                if text.starts_with('\'') {
                    vec![text[1..text.len() - 1].to_string()]
                } else {
                    vec![unescape_basic(&text[1..text.len() - 1])]
                }
            }
            _ => vec![self.node_text(key)],
        }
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
        if node.child_count() == 0 || node.kind() == "string" {
            return Some(node.end_byte());
        }
        let mut cursor = node.walk();
        let end = node.children(&mut cursor).filter_map(|c| self.content_end_byte(c)).max();
        end
    }
}

/// the value of a basic, literal or multi-line string token.
fn decode_string(text: &str) -> String {
    for quote in ["\"\"\"", "'''"] {
        if let Some(inner) = text.strip_prefix(quote).and_then(|t| t.strip_suffix(quote)) {
            // a newline right after the opening delimiter is trimmed
            let inner = inner.strip_prefix("\r\n").or_else(|| inner.strip_prefix('\n')).unwrap_or(inner);
            return if quote == "'''" { inner.to_string() } else { unescape_basic(inner) };
        }
    }
    if let Some(inner) = text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
        return inner.to_string();
    }
    match text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        Some(inner) => unescape_basic(inner),
        None => text.to_string(),
    }
}

/// Append a key segment: plain identifiers after `.`, others as `["…"]` (rules).
pub(crate) fn join_key(base: &str, key: &str) -> String {
    let plain = key.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || "_/@+-".contains(c));
    if plain {
        if base.is_empty() { key.to_string() } else { format!("{base}.{key}") }
    } else {
        format!("{base}[{}]", json_string(key))
    }
}

pub(crate) fn json_string(value: &str) -> String {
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

/// TOML basic-string escapes.
fn unescape_basic(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let hex = |chars: &mut std::str::Chars, n: usize| {
            let digits: String = chars.take(n).collect();
            u32::from_str_radix(&digits, 16).ok().and_then(char::from_u32)
        };
        match chars.next() {
            Some('b') => out.push('\x08'),
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('f') => out.push('\x0c'),
            Some('r') => out.push('\r'),
            Some('e') => out.push('\x1b'),
            Some('u') => out.extend(hex(&mut chars, 4)),
            Some('U') => out.extend(hex(&mut chars, 8)),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

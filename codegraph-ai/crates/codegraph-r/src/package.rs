// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the package metadata the R resolver needs, from `DESCRIPTION` (DCF:
//! `Package`, `Collate`) and `NAMESPACE` (`export`, `exportPattern`).

use serde::Serialize;
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Default, Serialize)]
pub struct Description {
    pub package: Option<String>,
    /// File names of `Collate`, in order (empty: alphabetical order of `R/`).
    pub collate: Vec<String>,
}

/// The fields of a DCF file: `Field: value` with continuation lines starting with blanks.
pub fn description(source: &str) -> Description {
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in source.lines() {
        if line.starts_with([' ', '\t']) {
            if let Some((_, value)) = fields.last_mut() {
                value.push(' ');
                value.push_str(line.trim());
            }
        } else if let Some((field, value)) = line.split_once(':') {
            fields.push((field.trim().to_owned(), value.trim().to_owned()));
        }
    }
    let get = |name: &str| fields.iter().find(|(f, _)| f == name).map(|(_, v)| v.clone());
    let collate = get("Collate").map(|v| split_collate(&v)).unwrap_or_default();
    Description { package: get("Package").filter(|p| !p.is_empty()), collate }
}

/// `Collate` entries: whitespace-separated, optionally quoted with ' or ".
fn split_collate(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = value.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut item = String::new();
        if c == '\'' || c == '"' {
            chars.next();
            for d in chars.by_ref() {
                if d == c {
                    break;
                }
                item.push(d);
            }
        } else {
            while let Some(&d) = chars.peek() {
                if d.is_whitespace() {
                    break;
                }
                item.push(d);
                chars.next();
            }
        }
        out.push(item);
    }
    out
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Namespace {
    pub exports: Vec<String>,
    pub export_patterns: Vec<String>,
}

/// The exports of a NAMESPACE file (R syntax: directive calls at top level, possibly
/// inside `if`).
pub fn namespace(source: &str) -> Namespace {
    let mut parser = Parser::new();
    let mut out = Namespace::default();
    if parser.set_language(&crate::ts_r::language()).is_err() {
        return out;
    }
    let Some(tree) = parser.parse(source, None) else { return out };
    collect(tree.root_node(), source.as_bytes(), &mut out);
    out
}

fn collect(node: Node, source: &[u8], out: &mut Namespace) {
    if node.kind() == "call" {
        let directive = node.child_by_field_name("function").and_then(|f| crate::model::name_of(f, source)).unwrap_or_default();
        if matches!(directive.as_str(), "export" | "exportPattern") {
            if let Some(arguments) = node.child_by_field_name("arguments") {
                let mut cursor = arguments.walk();
                for argument in arguments.named_children(&mut cursor).filter(|a| a.kind() == "argument") {
                    if let Some(value) = argument.child_by_field_name("value").and_then(|v| crate::model::name_of(v, source)) {
                        if directive == "export" {
                            out.exports.push(value);
                        } else {
                            out.export_patterns.push(value);
                        }
                    }
                }
            }
            return;
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect(child, source, out);
    }
}

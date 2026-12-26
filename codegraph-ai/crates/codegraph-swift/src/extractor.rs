// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor-based extraction with a model of types,
//   functions, call sites, labels and locals, adds SwiftPM manifest detection and conditional regions, and rewrites
//   tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Swift source code

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::{Node, Parser};

use crate::model::{analyze, Model};

/// file entity plus the types/functions/sites model.
pub struct SwiftIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// A SwiftPM manifest: `Package.swift` or a version-specific `Package@swift-X.swift`.
pub fn is_manifest(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n == "Package.swift" || (n.starts_with("Package@swift-") && n.ends_with(".swift")))
}

/// Extract code entities and relationships from Swift source code
pub fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<SwiftIR, ParserError> {
    let mut parser = Parser::new();
    let language = tree_sitter_swift::LANGUAGE.into();
    parser
        .set_language(&language)
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;

    let mut tree = parser
        .parse(source, None)
        .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;

    // tree-sitter-swift requires a body even for valid @_silgen_name foreign declarations.
    // Retry only those exact error spans. Adding the synthetic body without a newline
    // preserves source line provenance.
    let mut foreign = Vec::new();
    collect_foreign_declarations(tree.root_node(), source, &mut foreign);
    let mut compatible = source.to_owned();
    for (_, end, _, _) in foreign.iter().rev() {
        compatible.insert_str(*end, " {}");
    }
    if !foreign.is_empty() {
        tree = parser
            .parse(&compatible, None)
            .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
    }
    let root_node = tree.root_node();

    if root_node.has_error() {
        return Err(ParserError::SyntaxError(file_path.to_path_buf(), 0, 0, "Syntax error".to_string()));
    }

    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "swift".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    let mut model = analyze(root_node, compatible.as_bytes(), is_manifest(file_path));
    for function in &mut model.functions {
        if foreign.iter().any(|(_, _, first, last)| function.line_start >= *first && function.line_start <= *last) {
            function.has_body = false;
            function.complexity = None;
            function.signature = function.signature.trim_end_matches(" {}").to_string();
        }
    }
    Ok(SwiftIR { module, model, source: source.to_string() })
}

fn collect_foreign_declarations(
    node: Node,
    source: &str,
    spans: &mut Vec<(usize, usize, usize, usize)>,
) {
    if node.is_error() {
        let text = node.utf8_text(source.as_bytes()).unwrap_or("").trim();
        let parent_start = node
            .parent()
            .map(|parent| parent.start_byte())
            .unwrap_or(node.start_byte());
        let prefix = source
            .get(parent_start..node.start_byte())
            .unwrap_or("")
            .trim();
        let foreign = (text.starts_with("@_silgen_name(\"") && text.contains("\")"))
            || (text.starts_with("func ")
                && prefix.starts_with("@_silgen_name(\"")
                && prefix.contains("\")"));
        if foreign && text.contains("func ") && !text.contains('{') && !text.contains('}') {
            let start = if text.starts_with("func ") {
                parent_start
            } else {
                node.start_byte()
            };
            spans.push((
                start,
                node.end_byte(),
                source[..start].bytes().filter(|b| *b == b'\n').count() + 1,
                node.end_position().row + 1,
            ));
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_foreign_declarations(child, source, spans);
    }
}

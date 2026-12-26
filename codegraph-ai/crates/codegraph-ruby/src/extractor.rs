// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces visitor-based extraction with a RubyIR built from a
//   new model of declarations, methods and call sites; adds unit tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Ruby source code.

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::model::{analyze, Model};

/// file entity plus the declarations/methods/sites model.
pub(crate) struct RubyIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// Extract code entities and relationships from Ruby source code; a file with a syntax
/// error is rejected as a whole.
pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<RubyIR, ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_ruby::LANGUAGE.into())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
    let root = tree.root_node();
    if root.has_error() {
        return Err(ParserError::SyntaxError(file_path.to_path_buf(), 0, 0, "Syntax error".to_string()));
    }
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "ruby".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(RubyIR { module, model: analyze(root, source.as_bytes()), source: source.to_string() })
}

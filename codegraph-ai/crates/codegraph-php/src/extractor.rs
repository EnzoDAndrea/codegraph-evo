// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces tree-sitter AST extraction into CodeIR with a PhpIR
//   holding the file entity, a namespace/declaration/call-site model and the source text; unit tests now check the
//   model.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for PHP source code.

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::model::{analyze, Model};

/// file entity plus the namespaces/declarations/sites model.
pub(crate) struct PhpIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// Extract code entities and relationships from PHP source code; a file with a syntax
/// error is rejected as a whole.
pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<PhpIR, ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&crate::ts_php::language())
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
        language: "php".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(PhpIR { module, model: analyze(root, source.as_bytes()), source: source.to_string() })
}

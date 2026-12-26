// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor with a model-based analysis returning an
//   Elm-specific IR and replaces the tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Elm source code.

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::model::{analyze, Model};

/// file entity plus the declarations/imports/sites model.
pub(crate) struct ElmIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// Extract code entities and relationships from Elm source code.
pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<ElmIR, ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_elm::LANGUAGE.into())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "elm".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(ElmIR { module, model: analyze(tree.root_node(), source.as_bytes()), source: source.to_string() })
}

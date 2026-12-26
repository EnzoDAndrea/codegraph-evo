// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Extracts a model of declarations, imports and call sites
//   instead of a visitor-based IR; replaces the tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Haskell source code.

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::model::{analyze, Model};

/// file entity plus the declarations/imports/sites model.
pub(crate) struct HaskellIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// Extract code entities and relationships from Haskell source code.
pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<HaskellIR, ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&crate::ts_haskell::language())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
    let model = analyze(tree.root_node(), source.as_bytes());
    let module = ModuleEntity {
        // A file without a module header is module Main.
        name: model.module.clone().unwrap_or_else(|| "Main".to_string()),
        path: file_path.display().to_string(),
        language: "haskell".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(HaskellIR { module, model, source: source.to_string() })
}

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces CodeIR with a DartIR holding the module, a declaration
//   model and the source text, built by the new model analysis.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Dart source code

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::model::{analyze, Model};
use crate::ts_dart;

/// module entity plus the declarations/directives/sites model.
pub(crate) struct DartIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// Extract code entities and relationships from Dart source code
pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<DartIR, ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&ts_dart::language())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
    let module_name = file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string();
    let module = ModuleEntity {
        name: module_name,
        path: file_path.display().to_string(),
        language: "dart".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(DartIR { module, model: analyze(tree.root_node(), source.as_bytes()), source: source.to_string() })
}

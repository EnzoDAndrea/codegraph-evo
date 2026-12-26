// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Extracts a model of templates, methods and call sites with
//   local shadowing instead of a visitor-based IR; replaces the tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Scala source code.

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::model::{analyze, Model};

/// file entity plus the templates/methods/sites model.
pub(crate) struct ScalaIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<ScalaIR, ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&crate::ts_scala::language())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "scala".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    let model = analyze(tree.root_node(), source.as_bytes(), &module.name);
    Ok(ScalaIR { module, model, source: source.to_string() })
}

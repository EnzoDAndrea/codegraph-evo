// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Extracts the Groovy model with its own lexer and parser instead
//   of a tree-sitter visitor; replaces the tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Groovy model extraction (own lexer and parser, no grammar).

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;

use crate::model::{analyze, Model};

pub(crate) struct GroovyIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<GroovyIR, ParserError> {
    let stem = file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string();
    let model = analyze(source, &stem);
    let module = ModuleEntity {
        name: stem,
        path: file_path.display().to_string(),
        language: "groovy".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(GroovyIR { module, model, source: source.to_string() })
}

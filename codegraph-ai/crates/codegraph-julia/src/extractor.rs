// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces tree-sitter extraction with a model of the Julia
//   syntax tree, returning a JuliaIR with the file entity, model, source and a byte-to-line helper.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Julia source code

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;

use crate::model::{analyze, Model};

/// file entity plus the model of the JuliaSyntax tree.
pub(crate) struct JuliaIR {
    pub module: ModuleEntity,
    pub model: Model,
    pub source: String,
}

impl JuliaIR {
    /// 1-based line of a byte offset.
    pub fn line_of(&self, byte: usize) -> usize {
        self.source.as_bytes()[..byte.min(self.source.len())].iter().filter(|&&b| b == b'\n').count() + 1
    }
}

/// Extract code entities and relationships from Julia source code
pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<JuliaIR, ParserError> {
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "julia".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(JuliaIR { module, model: analyze(source), source: source.to_string() })
}

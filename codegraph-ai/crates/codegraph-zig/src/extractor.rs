// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces tree-sitter extraction with a native Zig parser and
//   model, returning a ZigIR; files the parser rejects become syntax errors.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the file entity and the model of a Zig file (native parser).

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;

use crate::model::{build, Model};

pub struct ZigIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// Extract the model of a Zig file; a file Zig's parser rejects is a syntax error.
pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<ZigIR, ParserError> {
    let model = build(source.as_bytes()).map_err(|e| {
        let line = source.as_bytes()[..e.offset.min(source.len())].iter().filter(|b| **b == b'\n').count() + 1;
        ParserError::SyntaxError(file_path.to_path_buf(), line, 0, e.message)
    })?;
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "zig".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(ZigIR { module, model, source: source.to_string() })
}

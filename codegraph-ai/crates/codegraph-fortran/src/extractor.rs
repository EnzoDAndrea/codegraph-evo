// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces tree-sitter extraction with a statement-scanner model,
//   returning a FortranIR that holds the file entity, model and source text.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Fortran model extraction (statement scanner, no grammar).

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;

use crate::model::{analyze, Model};

pub(crate) struct FortranIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<FortranIR, ParserError> {
    let model = analyze(source);
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "fortran".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(FortranIR { module, model, source: source.to_string() })
}

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces tree-sitter extraction with a reference-format scanner
//   producing a COBOL model of programs, sections, paragraphs, PERFORMs, CALLs and COPYs; EXEC blocks are opaque;
//   rewrites tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! COBOL extraction. the
//! source is tokenized in reference format and its program structure follows the
//! compiler's sentence rules; EXEC blocks are opaque.

use crate::reference_format::tokenize;
use crate::structure::{analyze, Model};
use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;

pub struct CobolIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

pub fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<CobolIR, ParserError> {
    let module_name = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    let module = ModuleEntity {
        name: module_name,
        path: file_path.display().to_string(),
        language: "cobol".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(CobolIR { module, model: analyze(&tokenize(source)), source: source.to_string() })
}

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces visitor-based extraction with an ObjcIR holding the
//   file module and the analysis from a new model module.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Objective-C source code

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;

use crate::model::{analyze_source, Analysis};

/// file entity and the analysis of the file (facts and node descriptions).
pub(crate) struct ObjcIR {
    pub module: ModuleEntity,
    pub analysis: Analysis,
    /// the file text, for the `__attribute__((…))` of the declarations.
    pub source: String,
}

/// Extract code entities and relationships from Objective-C source code
pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<ObjcIR, ParserError> {
    let analysis = analyze_source(source);
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "objc".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(ObjcIR { module, analysis, source: source.to_owned() })
}

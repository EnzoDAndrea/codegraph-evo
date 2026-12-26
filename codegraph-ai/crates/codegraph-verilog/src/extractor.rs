// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the tree-sitter visitor with a native model-based
//   extraction that returns a Verilog-specific IR and detects SystemVerilog by file extension.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the file entity and the model (union of the preprocessor
//! projections) of SystemVerilog/Verilog source code.

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;

use crate::model::{build, Model};

pub struct VerilogIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// `.sv`/`.svh` are SystemVerilog (IEEE 1800-2017), `.v`/`.vh` Verilog (IEEE 1364-2005).
pub fn is_systemverilog(file_path: &Path) -> bool {
    matches!(file_path.extension().and_then(|e| e.to_str()).unwrap_or(""), "sv" | "svh")
}

/// Extract the model of a file; a file whose default configuration (no external macro
/// defined) does not preprocess is a syntax error; residual syntax errors make the model
/// partial.
pub fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<VerilogIR, ParserError> {
    let mut sv = is_systemverilog(file_path);
    let model = match build(source, sv) {
        Ok(model) if model.partial.is_empty() || file_path.extension().and_then(|e| e.to_str()) != Some("vh") => model,
        // a `.vh` header has no language of its own (its includer's);
        // one that only IEEE 1800-2017 parses completely is SystemVerilog (Linguist: `.vh`
        // SystemVerilog); otherwise it stays Verilog (partial, or the error)
        verilog if file_path.extension().and_then(|e| e.to_str()) == Some("vh") => match (verilog, build(source, true)) {
            (_, Ok(model)) if model.partial.is_empty() => {
                sv = true;
                model
            }
            (Ok(model), _) => model,
            (Err(error), _) => return Err(ParserError::SyntaxError(file_path.to_path_buf(), error.line, error.col, error.message)),
        },
        Ok(model) => model,
        Err(e) => return Err(ParserError::SyntaxError(file_path.to_path_buf(), e.line, e.col, e.message)),
    };
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: if sv { "systemverilog" } else { "verilog" }.to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(VerilogIR { module, model, source: source.to_string() })
}

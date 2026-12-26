// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces tree-sitter extraction with the native Tcl parser and
//   a model, returning a TclIR; invalid Tcl becomes a syntax error and SDC/EDA data is collected from the model
//   commands.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Tcl source code

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;

use crate::eda::{classify_eda_command, is_eda_command, EdaData};
use crate::model::{analyze, Model};
use crate::parse::parse;
use crate::sdc::{extract_sdc_from_args, is_sdc_command, SdcData};

/// Extra Tcl-specific data beyond the graph model
pub struct TclExtraData {
    pub sdc: SdcData,
    pub eda: EdaData,
}

/// file entity plus the namespaces/procedures/sites model.
pub struct TclIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// Extract code entities from Tcl source code; a script Tcl would reject (unbalanced
/// braces, brackets or quotes, characters after a closing brace or quote) is a syntax error.
pub fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<(TclIR, TclExtraData), ParserError> {
    let script = parse(source.as_bytes()).map_err(|e| {
        let line = source.as_bytes()[..e.offset.min(source.len())].iter().filter(|b| **b == b'\n').count() + 1;
        ParserError::SyntaxError(file_path.to_path_buf(), line, 0, e.message.to_string())
    })?;
    let model = analyze(&script, source.as_bytes());
    let mut extra = TclExtraData { sdc: SdcData::default(), eda: EdaData::default() };
    for (name, args) in &model.commands {
        if is_sdc_command(name) {
            if let Some(constraint) = extract_sdc_from_args(name, args) {
                extra.sdc.add(constraint);
            }
        }
        if is_eda_command(name) {
            if let Some(command) = classify_eda_command(name, args.clone()) {
                extra.eda.add(command);
            }
        }
    }
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "tcl".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok((TclIR { module, model, source: source.to_string() }, extra))
}

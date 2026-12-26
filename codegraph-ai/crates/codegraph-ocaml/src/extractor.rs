// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor with a model-based analysis returning an
//   OCaml-specific IR, adds interface detection and a unit_name function, and removes the old tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for OCaml source code.

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::model::{analyze, Model};

/// file entity plus the modules/items/values/sites model.
pub(crate) struct OcamlIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// `.mli` files use the OCaml interface grammar.
fn is_interface(file_path: &Path) -> bool {
    file_path.extension().and_then(|e| e.to_str()) == Some("mli")
}

/// The unit name of a file: its stem with the first letter upper case.
pub fn unit_name(file_path: &Path) -> String {
    let stem = file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown");
    let mut chars = stem.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Extract code entities and relationships from OCaml source code
pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<OcamlIR, ParserError> {
    let interface = is_interface(file_path);
    let language: tree_sitter::Language =
        if interface { crate::ts_ocaml::LANGUAGE_OCAML_INTERFACE.into() } else { crate::ts_ocaml::LANGUAGE_OCAML.into() };
    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "ocaml".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    let mut model = analyze(tree.root_node(), source.as_bytes(), interface);
    model.modules[0].name = unit_name(file_path);
    Ok(OcamlIR { module, model, source: source.to_string() })
}

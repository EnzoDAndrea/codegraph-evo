// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the generic CodeIR with a TomlIR holding the file
//   module and a list of table and pair entries.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for TOML source code

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::visitor::{TomlEntry, TomlVisitor};

/// file module and table/pair entries.
pub struct TomlIR {
    pub module: ModuleEntity,
    pub entries: Vec<TomlEntry>,
}

/// Extract code entities from TOML source code
pub fn extract(
    source: &str,
    file_path: &Path,
    _config: &ParserConfig,
) -> Result<TomlIR, ParserError> {
    let mut parser = Parser::new();
    let language = crate::ts_toml::language();
    parser
        .set_language(&language)
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;

    let tree = parser.parse(source, None).ok_or_else(|| {
        ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string())
    })?;

    let root_node = tree.root_node();

    // TOML files often have minor syntax differences; we tolerate errors rather
    // than bailing out entirely — partial extraction is better than nothing.
    let module_name = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();

    let module = ModuleEntity {
        name: module_name,
        path: file_path.display().to_string(),
        language: "toml".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };

    let mut visitor = TomlVisitor::new(source.as_bytes());
    visitor.visit_document(root_node);

    Ok(TomlIR { module, entries: visitor.entries })
}

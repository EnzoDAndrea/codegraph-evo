// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Returns a CssIR with the module, imports and a list of style
//   entries instead of function entities; tests count entries.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for CSS source code

use codegraph_parser_api::{CodeIR, ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::visitor::{CssEntry, CssVisitor};

/// module and `@import`s in `ir`, style entries beside it.
pub(crate) struct CssIR {
    pub ir: CodeIR,
    pub entries: Vec<CssEntry>,
}

/// Extract code entities and relationships from CSS source code
pub(crate) fn extract(
    source: &str,
    file_path: &Path,
    _config: &ParserConfig,
) -> Result<CssIR, ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_css::LANGUAGE.into())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;

    let tree = parser.parse(source, None).ok_or_else(|| {
        ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string())
    })?;

    let root_node = tree.root_node();

    let mut ir = CodeIR::new(file_path.to_path_buf());

    let module_name = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    ir.module = Some(ModuleEntity {
        name: module_name,
        path: file_path.display().to_string(),
        language: "css".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    });

    let mut visitor = CssVisitor::new(source.as_bytes());
    visitor.visit_node(root_node);

    ir.imports = visitor.imports;
    ir.calls = visitor.calls;

    Ok(CssIR { ir, entries: visitor.entries })
}

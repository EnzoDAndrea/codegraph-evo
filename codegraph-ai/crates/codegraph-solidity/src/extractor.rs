// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Extracts a model of contracts, functions, imports and call
//   sites, plus compiler remappings from remappings.txt; replaces the old tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Solidity source code.

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::model::{analyze, Model};

pub(crate) enum Content {
    Source(Model),
    /// `remappings.txt` (prefix, target), as the compiler applies them.
    Remappings(Vec<(String, String)>),
}

/// file entity plus the contracts/functions/sites model.
pub(crate) struct SolidityIR {
    pub module: ModuleEntity,
    pub content: Content,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// `prefix=target` lines; a `context:` prefix restricts a remapping to one directory and is
/// kept in the prefix so the resolver does not apply it elsewhere.
pub(crate) fn remappings(source: &str) -> Vec<(String, String)> {
    source
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('=').map(|(p, t)| (p.trim().to_owned(), t.trim().to_owned())))
        .collect()
}

pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<SolidityIR, ParserError> {
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "solidity".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    if file_path.file_name().and_then(|n| n.to_str()) == Some("remappings.txt") {
        return Ok(SolidityIR { module, content: Content::Remappings(remappings(source)), source: source.to_string() });
    }
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_solidity::LANGUAGE.into())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
    Ok(SolidityIR { module, content: Content::Source(analyze(tree.root_node(), source.as_bytes())), source: source.to_string() })
}

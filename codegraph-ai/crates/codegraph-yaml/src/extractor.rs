// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Returns a YamlIR with the file module, nested key/value pairs
//   and alias references instead of the generic CodeIR.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for YAML source files

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::visitor::{YamlPair, YamlReference, YamlVisitor};

/// file module, nested pairs and alias references.
pub(crate) struct YamlIR {
    pub module: ModuleEntity,
    pub pairs: Vec<YamlPair>,
    pub references: Vec<YamlReference>,
}

/// Extract code entities and relationships from YAML source
pub(crate) fn extract(
    source: &str,
    file_path: &Path,
    _config: &ParserConfig,
) -> Result<YamlIR, ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_yaml::LANGUAGE.into())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;

    let tree = parser.parse(source, None).ok_or_else(|| {
        ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string())
    })?;

    let root_node = tree.root_node();

    let module_name = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();

    let module = ModuleEntity {
        name: module_name,
        path: file_path.display().to_string(),
        language: "yaml".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };

    let mut visitor = YamlVisitor::new(source.as_bytes());
    visitor.visit_node(root_node);

    // YAML has no imports or calls: only Contains and alias References.
    Ok(YamlIR { module, pairs: visitor.pairs, references: visitor.references })
}

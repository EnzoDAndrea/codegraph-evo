// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces CodeIR with an HclIR holding the file entity, an
//   entity model, a Terraform flag and the source text.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for HCL/Terraform source code

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::model::{analyze, Model};

/// file entity plus the entities/sites model.
pub(crate) struct HclIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// `.tf` files carry Terraform semantics; `.hcl`/`.tfvars` only syntax.
    pub terraform: bool,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// Extract code entities and relationships from HCL/Terraform source code
pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<HclIR, ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_hcl::LANGUAGE.into())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
    let terraform = file_path.extension().and_then(|e| e.to_str()) == Some("tf");
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "hcl".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(HclIR { module, model: analyze(tree.root_node(), source.as_bytes(), terraform), terraform, source: source.to_string() })
}

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces visitor-based extraction with a new KotlinIR built
//   from the model analysis and declaration properties.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Kotlin source code

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::model::{analyze, Model};
use crate::props::{node_at, props, DeclProps};

/// file entity, the model of the tree and the descriptive properties of
/// every declaration.
pub(crate) struct KotlinIR {
    pub module: ModuleEntity,
    pub model: Model,
    pub props: Vec<Option<DeclProps>>,
    pub line_ends: Vec<usize>,
    /// the tree has syntax errors; the model holds the error-free subtrees only.
    pub partial: bool,
}

/// Extract code entities and relationships from Kotlin source code
pub fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<KotlinIR, ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&crate::ts_kotlin::language())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;
    // the grammar does not read `context(…)` before a declaration
    let crate::context::Prepared { text: readable, contexts, .. } = crate::context::prepare(source);
    let tree = parser
        .parse(readable.as_ref(), None)
        .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
    let root = tree.root_node();
    // a syntax error never drops the whole file: the model skips the ERROR/MISSING subtrees
    // (crate::model::named_children) and the file is marked partial.
    let partial = root.has_error();
    let model = analyze(root, readable.as_bytes(), &contexts);
    let props = model.decls.iter().map(|d| node_at(root, d.start, d.end).map(|n| props(n, source.as_bytes()))).collect();
    let line_ends = model.decls.iter().map(|d| source.as_bytes()[..d.end.min(source.len())].iter().filter(|&&b| b == b'\n').count() + 1).collect();
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "kotlin".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(KotlinIR { module, model, props, line_ends, partial })
}

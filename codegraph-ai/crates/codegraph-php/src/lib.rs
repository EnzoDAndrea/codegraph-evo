// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor module with complexity, model and ts_php
//   modules and adds a public tree_sitter_language() function exposing the PHP grammar.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! # codegraph-php
//!
//! PHP parser for CodeGraph - extracts code entities and relationships from PHP source files.
//!
//! ## Features
//!
//! - Parse PHP source files
//! - Extract functions, classes, interfaces, traits, and enums
//! - Track relationships (calls, imports, inheritance, implementations)
//! - Full integration with codegraph-parser-api
//!
//! ## Quick Start
//!
//! ```rust,no_run
//! use codegraph_php::PhpParser;
//! use codegraph_parser_api::CodeParser;
//! use codegraph::CodeGraph;
//! use std::path::Path;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut graph = CodeGraph::in_memory()?;
//! let parser = PhpParser::new();
//!
//! let file_info = parser.parse_file(Path::new("index.php"), &mut graph)?;
//! println!("Parsed {} functions", file_info.functions.len());
//! # Ok(())
//! # }
//! ```
//!
//! **Author:** Andrey Vasilevsky \<anvanster@gmail.com\>
//! **License:** Apache-2.0
//! **Repository:** <https://github.com/anvanster/codegraph>

mod complexity;
mod extractor;
mod mapper;
pub mod model;
mod parser_impl;
pub mod ts_php;

// Re-export parser-api types for convenience
pub use codegraph_parser_api::{
    CodeParser, FileInfo, ParserConfig, ParserError, ParserMetrics, ProjectInfo,
};

// Export the PHP parser implementation
pub use parser_impl::PhpParser;

/// the grammar the common type-flow pass of the server re-parses these sources with.
pub fn tree_sitter_language() -> tree_sitter::Language {
    ts_php::language()
}


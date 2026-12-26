// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds evidence, go_mod, signature and recovery modules, plus
//   public tree_sitter_language and read_tree functions.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! # codegraph-go
//!
//! Go parser for CodeGraph - extracts code entities and relationships from Go source files.
//!
//! ## Features
//!
//! - Parse Go source files
//! - Extract functions, structs, interfaces, and packages
//! - Track relationships (calls, imports, interface implementations)
//! - Full integration with codegraph-parser-api
//!
//! ## Quick Start
//!
//! ```rust,no_run
//! use codegraph_go::GoParser;
//! use codegraph_parser_api::CodeParser;
//! use codegraph::CodeGraph;
//! use std::path::Path;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut graph = CodeGraph::in_memory()?;
//! let parser = GoParser::new();
//!
//! let file_info = parser.parse_file(Path::new("main.go"), &mut graph)?;
//! println!("Parsed {} functions", file_info.functions.len());
//! # Ok(())
//! # }
//! ```
//!
//! **Author:** Andrey Vasilevsky \<anvanster@gmail.com\>
//! **License:** Apache-2.0
//! **Repository:** <https://github.com/anvanster/codegraph>

mod evidence;
mod go_mod;
mod signature;
mod extractor;
mod mapper;
mod parser_impl;
mod recovery;
mod visitor;

// Re-export parser-api types for convenience
pub use codegraph_parser_api::{
    CodeParser, FileInfo, ParserConfig, ParserError, ParserMetrics, ProjectInfo,
};

// Export the Go parser implementation
pub use parser_impl::GoParser;

/// the grammar the common type-flow pass of the server re-parses these sources with.
pub fn tree_sitter_language() -> tree_sitter::Language {
    tree_sitter_go::LANGUAGE.into()
}

/// the tree the parser reads a source from, also with syntax errors (the pieces that cannot be read are
/// left out, every offset is the source's); None when nothing can be read.
pub fn read_tree(source: &str) -> Option<tree_sitter::Tree> {
    recovery::read(source).map(|r| r.map_or_else(|partial| partial.tree, |tree| tree))
}

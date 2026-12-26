// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Registers new modules for decoded sources, embedded templates,
//   evidence, grammar, module bindings and package resolution, and exposes a function returning the tree-sitter
//   language for a path.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! # codegraph-typescript
//!
//! TypeScript/JavaScript parser for CodeGraph - extracts code entities and relationships.
//!
//! ## Features
//!
//! - Parse TypeScript and JavaScript files
//! - Extract functions, classes, interfaces, and modules
//! - Track relationships (calls, imports, inheritance, implementations)
//! - Support for modern JS/TS features (arrow functions, async/await, decorators)
//! - Full integration with codegraph-parser-api
//!
//! ## Quick Start
//!
//! ```rust,no_run
//! use codegraph_typescript::TypeScriptParser;
//! use codegraph_parser_api::CodeParser;
//! use codegraph::CodeGraph;
//! use std::path::Path;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut graph = CodeGraph::in_memory()?;
//! let parser = TypeScriptParser::new();
//!
//! let file_info = parser.parse_file(Path::new("src/index.ts"), &mut graph)?;
//! println!("Parsed {} functions", file_info.functions.len());
//! # Ok(())
//! # }
//! ```
//!
//! **Author:** Andrey Vasilevsky \<anvanster@gmail.com\>
//! **License:** Apache-2.0
//! **Repository:** <https://github.com/anvanster/codegraph>

mod decoded_source;
mod embedded;
mod evidence;
mod extractor;
mod grammar;
mod mapper;
mod module_bindings;
mod package_resolution;
mod parser_impl;
mod visitor;

// Re-export parser-api types for convenience
pub use codegraph_parser_api::{
    CodeParser, FileInfo, ParserConfig, ParserError, ParserMetrics, ProjectInfo,
};

// Export the TypeScript parser implementation
pub use embedded::reconcile_component_templates;
pub use embedded::resolve_angular_component_calls;
pub use module_bindings::{ModuleBindingIndex, ModuleUse};
pub use package_resolution::set_workspace_roots;
pub use parser_impl::TypeScriptParser;

/// the grammar the common type-flow pass of the server re-parses a TS/JS source with
/// (TypeScript for `.ts`/`.mts`/`.cts`, TSX for the JSX-capable rest).
pub fn tree_sitter_language(path: &str) -> tree_sitter::Language {
    let typescript = [".ts", ".mts", ".cts"].iter().any(|suffix| path.ends_with(suffix));
    if typescript { grammar::LANGUAGE_TYPESCRIPT.into() } else { grammar::LANGUAGE_TSX.into() }
}

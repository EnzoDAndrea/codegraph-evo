// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor module with a new model module and exposes
//   the Swift grammar handle.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Swift parser for CodeGraph
//!
//! This crate provides Swift language support for the CodeGraph code analysis tool.
//! It uses tree-sitter-swift to parse Swift source files and extract code entities
//! and relationships.
//!
//! # Example
//!
//! ```rust
//! use codegraph::CodeGraph;
//! use codegraph_swift::SwiftParser;
//! use codegraph_parser_api::CodeParser;
//! use std::path::Path;
//!
//! let parser = SwiftParser::new();
//! let mut graph = CodeGraph::in_memory().unwrap();
//!
//! let source = r#"
//! class Person {
//!     var name: String
//!     init(name: String) {
//!         self.name = name
//!     }
//! }
//! "#;
//!
//! let file_info = parser.parse_source(source, Path::new("Person.swift"), &mut graph).unwrap();
//! assert!(!file_info.classes.is_empty());
//! ```
//!
//! **Author:** Andrey Vasilevsky \<anvanster@gmail.com\>
//! **License:** Apache-2.0
//! **Repository:** <https://github.com/anvanster/codegraph>

mod extractor;
mod mapper;
mod model;
mod parser_impl;

pub use parser_impl::SwiftParser;

/// the grammar the common type-flow pass of the server re-parses these sources with.
pub fn tree_sitter_language() -> tree_sitter::Language {
    tree_sitter_swift::LANGUAGE.into()
}


// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds a model module, makes the ts_perl module public and
//   removes the visitor module.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! # codegraph-perl
//!
//! Perl parser for CodeGraph - extracts code entities and relationships from Perl source files.
//!
//! ## Features
//!
//! - Parse Perl source files (.pl, .pm, .t)
//! - Extract subroutines and packages
//! - Track relationships (calls, imports via use/require)
//! - Full integration with codegraph-parser-api
//!
//! ## Quick Start
//!
//! ```rust,no_run
//! use codegraph_perl::PerlParser;
//! use codegraph_parser_api::CodeParser;
//! use codegraph::CodeGraph;
//! use std::path::Path;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut graph = CodeGraph::in_memory()?;
//! let parser = PerlParser::new();
//!
//! let source = r#"
//! sub greet {
//!     my ($name) = @_;
//!     print "Hello, $name!\n";
//! }
//! "#;
//!
//! let file_info = parser.parse_source(source, Path::new("hello.pl"), &mut graph)?;
//! println!("Parsed {} subroutines", file_info.functions.len());
//! # Ok(())
//! # }
//! ```
//!
//! **Author:** Andrey Vasilevsky \<anvanster@gmail.com\>
//! **License:** Apache-2.0

mod extractor;
mod mapper;
pub mod model;
mod parser_impl;
pub mod ts_perl;

// Re-export parser-api types for convenience
pub use codegraph_parser_api::{
    CodeParser, FileInfo, ParserConfig, ParserError, ParserMetrics, ProjectInfo,
};

// Export the Perl parser implementation
pub use parser_impl::PerlParser;

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the tree-sitter modules with native model, parse,
//   preprocessor and UVM catalog modules and updates the crate documentation to match.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! # codegraph-verilog
//!
//! Verilog parser for CodeGraph - extracts code entities and relationships
//! from Verilog source files.
//!
//! ## Features
//!
//! - Parse Verilog (`.v`, `.vh`) and SystemVerilog (`.sv`, `.svh`) source files with a
//!   native preprocessor and parser (PARSE-001)
//! - Extract design units, functions and tasks, instances and call sites
//! - Track includes; instances and calls are resolved by the server (`verilog_bindings`)
//! - Full integration with codegraph-parser-api
//!
//! ## Quick Start
//!
//! ```rust,no_run
//! use codegraph_verilog::VerilogParser;
//! use codegraph_parser_api::CodeParser;
//! use codegraph::CodeGraph;
//! use std::path::Path;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut graph = CodeGraph::in_memory()?;
//! let parser = VerilogParser::new();
//!
//! let file_info = parser.parse_file(Path::new("counter.v"), &mut graph)?;
//! println!("Parsed {} modules", file_info.classes.len());
//! # Ok(())
//! # }
//! ```
//!
//! **Author:** Andrey Vasilevsky \<anvanster@gmail.com\>
//! **License:** Apache-2.0
//! **Repository:** <https://github.com/anvanster/codegraph>

mod extractor;
mod mapper;
pub mod model;
pub mod parse;
mod parser_impl;
pub mod pp;
pub mod uvm_catalog;

pub use codegraph_parser_api::{
    CodeParser, FileInfo, ParserConfig, ParserError, ParserMetrics, ProjectInfo,
};
pub use parser_impl::VerilogParser;

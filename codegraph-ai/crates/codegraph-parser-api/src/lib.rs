// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds C-family attribute, macro-function and recovery modules,
//   re-exports tree_sitter, and exports new comment and embedding-text helpers.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! CodeGraph Parser API
//!
//! Shared trait and types for building CodeGraph language parsers.
//!
//! This crate provides the foundation for implementing language parsers that work
//! with the CodeGraph database. It defines:
//!
//! - **CodeParser trait**: The core interface all parsers must implement
//! - **Entity types**: Language-agnostic representations of code elements (functions, classes, etc.)
//! - **Relationship types**: Representations of code dependencies (calls, imports, etc.)
//! - **Configuration**: Customizable parser behavior
//! - **Metrics**: Performance and success tracking
//! - **Error handling**: Comprehensive error types
//!
//! # Example
//!
//! ```rust,ignore
//! use codegraph_parser_api::{CodeParser, ParserConfig, ParserError, FileInfo};
//! use codegraph::CodeGraph;
//! use std::path::Path;
//!
//! struct MyParser {
//!     config: ParserConfig,
//! }
//!
//! impl CodeParser for MyParser {
//!     fn language(&self) -> &str {
//!         "mylang"
//!     }
//!
//!     fn file_extensions(&self) -> &[&str] {
//!         &[".my"]
//!     }
//!
//!     fn parse_file(&self, path: &Path, graph: &mut CodeGraph) -> Result<FileInfo, ParserError> {
//!         // Implementation here
//!         todo!()
//!     }
//!
//!     fn parse_source(&self, source: &str, file_path: &Path, graph: &mut CodeGraph)
//!         -> Result<FileInfo, ParserError> {
//!         // Implementation here
//!         todo!()
//!     }
//!
//!     fn config(&self) -> &ParserConfig {
//!         &self.config
//!     }
//!
//!     fn metrics(&self) -> ParserMetrics {
//!         ParserMetrics::default()
//!     }
//!
//!     fn reset_metrics(&mut self) {
//!         // Reset internal metrics
//!     }
//! }
//! ```
//!
//! **Author:** Andrey Vasilevsky \<anvanster@gmail.com\>
//! **License:** Apache-2.0
//! **Repository:** <https://github.com/anvanster/codegraph>

pub mod cfamily_attributes;
pub mod cfamily_macro_functions;
pub mod cfamily_recovery;
pub mod complexity;
pub mod config;
pub mod entities;
pub mod errors;
pub mod ir;
pub mod metrics;
pub mod recovery;
pub mod relationships;
pub mod traits;
/// the tree-sitter the parsers share, for the common type-flow pass of the server.
pub use tree_sitter;

// Re-export commonly used types
pub use complexity::{ComplexityBuilder, ComplexityMetrics};
pub use config::ParserConfig;
pub use entities::{
    body_prefix_of_lines, leading_comment, truncate_at_char_boundary, truncate_body_prefix, ClassEntity, CommentSyntax, with_embedding_text, Field, FunctionEntity,
    ModuleEntity, Parameter, TraitEntity, BODY_PREFIX_MAX_CHARS,
};
pub use errors::{ParserError, ParserResult};
pub use ir::CodeIR;
pub use metrics::ParserMetrics;
pub use relationships::{
    CallRelation, ImplementationRelation, ImportRelation, InheritanceRelation, TypeReference,
};
pub use traits::{CodeParser, FileInfo, ProjectInfo};

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor module with model and ts_scala modules and
//   exposes the Scala grammar handle.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Scala parser for CodeGraph

mod extractor;
mod mapper;
pub mod model;
mod parser_impl;
pub mod ts_scala;

pub use parser_impl::ScalaParser;

/// the grammar the common type-flow pass of the server re-parses these sources with.
pub fn tree_sitter_language() -> tree_sitter::Language {
    ts_scala::language()
}

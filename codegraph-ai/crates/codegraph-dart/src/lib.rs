// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor module with a model module and adds a
//   public tree_sitter_language function.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Dart parser for CodeGraph

mod extractor;
mod mapper;
mod model;
mod parser_impl;
mod ts_dart;

pub use parser_impl::DartParser;

/// the grammar the common type-flow pass of the server re-parses these sources with.
pub fn tree_sitter_language() -> tree_sitter::Language {
    ts_dart::language()
}

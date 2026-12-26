// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds a model module, removes the visitor module and exposes
//   tree_sitter_language().
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Ruby parser for CodeGraph
//!
//! This crate provides Ruby source code parsing capabilities, extracting
//! code entities and their relationships for building code graphs.
//!
//! **Author:** Andrey Vasilevsky \<anvanster@gmail.com\>
//! **License:** Apache-2.0
//! **Repository:** <https://github.com/anvanster/codegraph>

mod extractor;
mod mapper;
pub mod model;
mod parser_impl;

pub use parser_impl::RubyParser;

/// the grammar the common type-flow pass of the server re-parses these sources with.
pub fn tree_sitter_language() -> tree_sitter::Language {
    tree_sitter_ruby::LANGUAGE.into()
}

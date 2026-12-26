// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor module with a new model module and exposes
//   the Solidity grammar handle.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Solidity parser for CodeGraph

mod extractor;
mod mapper;
mod model;
mod parser_impl;

pub use parser_impl::SolidityParser;

/// the grammar the common type-flow pass of the server re-parses these sources with.
pub fn tree_sitter_language() -> tree_sitter::Language {
    tree_sitter_solidity::LANGUAGE.into()
}

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds evidence and preproc modules and exposes
//   tree_sitter_language(), prepared_text() and alternative_text() for preprocessor-aware re-parsing.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! C# parser for CodeGraph
//!
//! This crate provides C# source code parsing capabilities, extracting
//! code entities and their relationships for building code graphs.
//!
//! **Author:** Andrey Vasilevsky \<anvanster@gmail.com\>
//! **License:** Apache-2.0
//! **Repository:** <https://github.com/anvanster/codegraph>

pub mod aspx;
mod extractor;
mod evidence;
mod mapper;
mod parser_impl;
mod preproc;
mod visitor;

pub use parser_impl::CSharpParser;


/// the grammar the common type-flow pass of the server re-parses these sources with.
pub fn tree_sitter_language() -> tree_sitter::Language {
    tree_sitter_c_sharp::LANGUAGE.into()
}

/// the text of a source as this parser reads it (branches of `#if` blanked when the
/// grammar rejects them, offsets unchanged), for the passes of the server that parse it again.
pub fn prepared_text(source: &str) -> std::borrow::Cow<'_, str> {
    preproc::prepare(source).text
}

/// the reading number `branch` (from 1) of the branches `prepared_text` leaves out, the one the open sites
/// with that `branch` were read in.
pub fn alternative_text(source: &str, branch: usize) -> Option<String> {
    preproc::alternatives(source).into_iter().nth(branch.checked_sub(1)?).map(|a| a.text)
}

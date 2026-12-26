// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Bindings to the vendored tree-sitter-haskell grammar

extern "C" {
    fn tree_sitter_haskell() -> *const ();
}

/// The tree-sitter LanguageFn for Haskell
pub const LANGUAGE: tree_sitter_language::LanguageFn =
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_haskell) };

/// Get the tree-sitter Language for Haskell
pub(crate) fn language() -> tree_sitter::Language {
    LANGUAGE.into()
}

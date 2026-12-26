// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! bindings to local, versioned TS/TSX grammars.
extern "C" {
    fn tree_sitter_typescript() -> *const ();
    fn tree_sitter_vue() -> *const ();
    fn tree_sitter_svelte() -> *const ();
    fn tree_sitter_angular() -> *const ();
    fn tree_sitter_typescript_expression() -> *const ();
    fn tree_sitter_html() -> *const ();
    fn tree_sitter_tsx() -> *const ();
}

pub const LANGUAGE_TYPESCRIPT: tree_sitter_language::LanguageFn =
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_typescript) };
pub const LANGUAGE_TSX: tree_sitter_language::LanguageFn =
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_tsx) };

pub const LANGUAGE_HTML: tree_sitter_language::LanguageFn =
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_html) };

pub const LANGUAGE_VUE: tree_sitter_language::LanguageFn =
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_vue) };

pub const LANGUAGE_SVELTE: tree_sitter_language::LanguageFn =
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_svelte) };

pub const LANGUAGE_ANGULAR: tree_sitter_language::LanguageFn =
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_angular) };

pub const LANGUAGE_TYPESCRIPT_EXPRESSION: tree_sitter_language::LanguageFn =
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_typescript_expression) };

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds header, declaration, annotation, macro-scope, evidence and
//   preprocessor-logic modules and exports macro facts, macro definition properties, declared locals, annotation
//   blanking and the grammar handle.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! C++ parser for CodeGraph
//!
//! This crate provides a C++ language parser that extracts code entities
//! (classes, structs, functions, namespaces) and their relationships from C++ source files.
//!
//! # Example
//!
//! ```rust
//! use codegraph::CodeGraph;
//! use codegraph_cpp::CppParser;
//! use codegraph_parser_api::CodeParser;
//! use std::path::Path;
//!
//! let parser = CppParser::new();
//! let mut graph = CodeGraph::in_memory().unwrap();
//!
//! let source = r#"
//!     class MyClass {
//!     public:
//!         void myMethod() {}
//!     };
//! "#;
//!
//! let file_info = parser.parse_source(source, Path::new("example.cpp"), &mut graph).unwrap();
//! println!("Found {} classes", file_info.classes.len());
//! ```
//!
//! **Author:** Andrey Vasilevsky \<anvanster@gmail.com\>
//! **License:** Apache-2.0
//! **Repository:** <https://github.com/anvanster/codegraph>

mod header;
pub use header::has_cpp_syntax;
mod declarations;
mod annotations;
mod macro_scope;
pub use macro_scope::expansion as macro_expansion;
mod evidence;
mod extractor;
mod mapper;
mod parser_impl;
mod preproc_logic;
mod visitor;

pub use parser_impl::CppParser;
/// annotation macros blanked, offsets unchanged (the server's type-flow pass parses files again).
pub use annotations::blank_annotations;

/// One `#define` of a source as the C++ parser reads it: name, first line, brace effect, identifier value.
pub type MacroNamespaceFact = (String, usize, Option<Vec<String>>, Option<String>, Option<String>, String);

/// for every `#define` of a source, the
/// brace effect (`cpp_brace_effect`), identifier value (`cpp_macro_identifier`), text and conditions the C++ parser records, so the
/// server can publish them on the macros of a header another parser (C, Objective-C) read.
pub fn macro_namespace_facts(source: &str) -> Vec<MacroNamespaceFact> {
    macro_scope::macro_symbols(source)
        .into_iter()
        .map(|m| { let conditions = m.conditions_text(); (m.name, m.line_start, m.brace_effect, m.identifier, m.body, conditions) })
        .collect()
}

/// the `#define`s of a source
/// classified as for a C++ file, as the `CodeFile` properties of the server's macro check
/// (`cpp_parameter_macros`, `cpp_specifier_macros`, `cpp_other_macros`); empty lists are left out.
pub fn macro_definition_properties(source: &str) -> Vec<(&'static str, Vec<String>)> {
    let definitions = macro_scope::macro_definitions(source);
    [
        ("cpp_parameter_macros", definitions.parameter),
        ("cpp_specifier_macros", definitions.specifier),
        ("cpp_other_macros", definitions.other),
    ]
    .into_iter()
    .filter(|(_, names)| !names.is_empty())
    .map(|(key, names)| (key, names.into_iter().collect()))
    .collect()
}

/// the variables the statement `text` (what a macro becomes in a function body) declares, each with the
/// expression tree a use of it would have.
pub fn declared_locals(text: &str) -> Vec<(String, serde_json::Value)> {
    evidence::declared_locals(text)
}

/// the grammar the common type-flow pass of the server re-parses these sources with.
pub fn tree_sitter_language() -> tree_sitter::Language {
    tree_sitter_cpp::LANGUAGE.into()
}

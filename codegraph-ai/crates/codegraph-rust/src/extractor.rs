// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Parses through a recovering reader so syntax errors yield a
//   partial result, and records type aliases, inline modules, declarations, macro sites, receiver chains and impl
//   trait paths as module attributes.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Rust source code using tree-sitter
//!
//! This module parses Rust source code and extracts entities and relationships
//! into a CodeIR representation.

use codegraph_parser_api::{CodeIR, ModuleEntity, ParserConfig, ParserError};
use std::path::Path;

use crate::visitor::{
    RustVisitor, DECLARATION_ATTRIBUTE, IMPL_TRAIT_ATTRIBUTE, INLINE_MODULE_ATTRIBUTE, ITEM_MACRO_ATTRIBUTE, ITEM_MACRO_SITE_ATTRIBUTE, MACRO_SITE_ATTRIBUTE,
    PARTIAL_ATTRIBUTE, RECEIVER_CHAIN_ATTRIBUTE, SCOPE_SEPARATOR, TYPE_ALIAS_ATTRIBUTE,
};

/// Extract code entities and relationships from Rust source code
///
/// # Arguments
/// * `source` - Rust source code as a string
/// * `file_path` - Path to the source file
/// * `config` - Parser configuration
///
/// # Returns
/// CodeIR containing all extracted entities and relationships
pub fn extract(
    source: &str,
    file_path: &Path,
    config: &ParserConfig,
) -> Result<CodeIR, ParserError> {
    // a syntax error costs what it touches, not the file
    let syntax_error = |line, column| ParserError::SyntaxError(file_path.to_path_buf(), line, column, "Syntax error".to_string());
    let (tree, partial) = match crate::recovery::read(source).ok_or_else(|| syntax_error(0, 0))? {
        Ok(tree) => (tree, None),
        Err(read) => (read.tree, read.partial.then_some(read.error)),
    };
    let root_node = tree.root_node();

    // Create IR for this file
    let mut ir = CodeIR::new(file_path.to_path_buf());

    // Create module entity for the file
    let module_name = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();

    let module = ModuleEntity {
        name: module_name.clone(),
        path: file_path.display().to_string(),
        language: "rust".to_string(),
        line_count: source.lines().count(),
        doc_comment: extract_file_doc(source, &tree),
        attributes: Vec::new(),
    };

    ir.module = Some(module);

    // Create visitor and walk the AST
    let mut visitor = RustVisitor::new(source.as_bytes(), config.clone());
    visitor.visit_node(root_node);

    // Transfer extracted entities to IR
    ir.functions = visitor.functions;
    ir.classes = visitor.classes;
    ir.traits = visitor.traits;
    ir.imports = visitor.imports;
    ir.calls = visitor.calls;
    ir.implementations = visitor.implementations;
    ir.inheritance = visitor.inheritance;
    ir.type_references = visitor.type_references;
    if let Some((row, column)) = partial {
        // (a file of which no declaration is left is a file that was not read)
        if ir.functions.is_empty() && ir.classes.is_empty() && ir.traits.is_empty() && visitor.declarations.is_empty() {
            return Err(syntax_error(row + 1, column));
        }
        if let Some(module) = ir.module.as_mut() {
            module.attributes.push(format!("{PARTIAL_ATTRIBUTE}{}:{column}: Syntax error", row + 1));
        }
    }
    // read by the mapper, not stored on the file node.
    if let Some(module) = ir.module.as_mut() {
        module.attributes.extend(visitor.type_aliases.into_iter().map(|a| format!("{TYPE_ALIAS_ATTRIBUTE}{a}")));
        module.attributes.extend(visitor.inline_modules.into_iter().map(|m| format!("{INLINE_MODULE_ATTRIBUTE}{m}")));
        module.attributes.extend(visitor.declarations.into_iter().map(|d| format!("{DECLARATION_ATTRIBUTE}{d}")));
        // .003: macro sites, receiver chains and trait paths of impls, read by the mapper.
        module.attributes.extend(visitor.macro_sites.into_iter().map(|o| format!("{MACRO_SITE_ATTRIBUTE}{o}")));
        module.attributes.extend(
            visitor.receiver_chains.into_iter().map(|(o, c)| format!("{RECEIVER_CHAIN_ATTRIBUTE}{o}{SCOPE_SEPARATOR}{c}")),
        );
        module.attributes.extend(visitor.impl_trait_refs.into_iter().map(|r| format!("{IMPL_TRAIT_ATTRIBUTE}{r}")));
        // item-level macro invocations and the argument positions of their sites
        module.attributes.extend(visitor.item_macros.into_iter().map(|m| format!("{ITEM_MACRO_ATTRIBUTE}{m}")));
        module.attributes.extend(
            visitor.item_macro_sites.into_iter().map(|(o, m)| format!("{ITEM_MACRO_SITE_ATTRIBUTE}{o}{SCOPE_SEPARATOR}{m}")),
        );
    }

    Ok(ir)
}

/// Extract documentation from the file level (if any)
fn extract_file_doc(source: &str, tree: &tree_sitter::Tree) -> Option<String> {
    let root = tree.root_node();
    let mut cursor = root.walk();
    let mut docs = Vec::new();

    // Look for inner doc comments (//!) at the start of the file
    for child in root.children(&mut cursor) {
        if child.kind() == "line_comment" {
            let text = child.utf8_text(source.as_bytes()).unwrap_or("");
            if let Some(rest) = text.strip_prefix("//!") {
                docs.push(rest.trim().to_string());
            }
        } else if child.kind() != "attribute_item" {
            // Stop looking once we hit non-doc content
            break;
        }
    }

    if docs.is_empty() {
        None
    } else {
        Some(docs.join("\n"))
    }
}

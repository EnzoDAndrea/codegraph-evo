// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Reparses the source with attributes and attribute macros
//   blanked, and with C-family error recovery, when that removes parse errors, keeping offsets unchanged.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for C source code
//!
//! This module provides two parsing modes:
//! - Strict mode: Fails on syntax errors (default, for clean code)
//! - Tolerant mode: Extracts what it can even with errors (for real-world code)

use codegraph_parser_api::{CallRelation, CodeIR, ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::preprocessor::CPreprocessor;
use crate::visitor::CVisitor;

/// Extraction options for controlling parser behavior
#[derive(Debug, Clone, Default)]
pub struct ExtractionOptions {
    /// If true, extract entities even when the AST has errors
    pub tolerant_mode: bool,
    /// If true, apply preprocessing to help parse kernel/system code
    pub preprocess: bool,
    /// If true, extract function calls for call graph
    pub extract_calls: bool,
    /// Additional type definitions from resolved headers (name, expansion).
    /// These are injected into the preprocessor before parsing.
    pub header_types: Vec<(String, String)>,
}

impl ExtractionOptions {
    /// Create options optimized for kernel/system code
    pub fn for_kernel_code() -> Self {
        Self {
            tolerant_mode: true,
            preprocess: true,
            extract_calls: true,
            header_types: Vec::new(),
        }
    }

    /// Create options for tolerant parsing of any code
    pub fn tolerant() -> Self {
        Self {
            tolerant_mode: true,
            preprocess: false,
            extract_calls: true,
            header_types: Vec::new(),
        }
    }
}

/// Result of extraction with additional metadata
#[derive(Debug)]
pub struct ExtractionResult {
    pub ir: CodeIR,
    /// Functions registered via module_init/module_exit (entry points)
    pub entry_points: Vec<String>,
    /// Functions registered via EXPORT_SYMBOL (public API)
    pub exported_symbols: Vec<String>,
    /// Number of syntax errors encountered (0 = clean parse)
    pub error_count: usize,
    /// Whether the file was fully parsed or partially
    pub is_partial: bool,
    /// Macros detected in the source
    pub detected_macros: Vec<String>,
}

/// Extract code entities and relationships from C source code (strict mode)
pub fn extract(
    source: &str,
    file_path: &Path,
    _config: &ParserConfig,
) -> Result<CodeIR, ParserError> {
    // Detect VMK/kernel code upfront — these files often parse without
    // ERROR nodes but produce wrong IR because tree-sitter doesn't know
    // the custom typedefs. Preprocess them immediately instead of waiting
    // for the tolerant fallback (which only triggers on SyntaxError).
    let needs_preprocess = source_needs_type_preamble(source);

    let options = ExtractionOptions {
        extract_calls: true,
        preprocess: needs_preprocess,
        ..Default::default()
    };

    let result = extract_with_options(source, file_path, &options)?;

    if result.is_partial {
        return Err(ParserError::SyntaxError(
            file_path.to_path_buf(),
            0,
            0,
            "Syntax error".to_string(),
        ));
    }

    Ok(result.ir)
}

/// Quick scan for type names that tree-sitter won't recognise as type
/// specifiers without preprocessing (stdint, kernel, VMware types).
pub fn source_needs_type_preamble(source: &str) -> bool {
    // Check the first ~4KB for common patterns (fast path for normal C files).
    //
    // Bug fix (GitHub issue #3): the old `&source[..4096]` raw byte slice
    // panics when a multi-byte UTF-8 char (CJK 3 bytes, emoji 4 bytes)
    // straddles the 4096-byte boundary — common in C source files with
    // Chinese / Japanese / Korean comments. `truncate_at_char_boundary`
    // walks back at most 3 bytes to land on a valid UTF-8 boundary.
    // The function only does `.contains()` checks afterwards, so losing
    // up to 3 trailing bytes is semantically harmless.
    let sample = codegraph_parser_api::truncate_at_char_boundary(source, 4096);

    // C99 stdint.h types — extremely common, tree-sitter doesn't know them
    sample.contains("uint8_t")
        || sample.contains("uint16_t")
        || sample.contains("uint32_t")
        || sample.contains("uint64_t")
        || sample.contains("int8_t")
        || sample.contains("int16_t")
        || sample.contains("int32_t")
        || sample.contains("int64_t")
        // Linux kernel types
        || sample.contains("vmk_")
        || sample.contains("VMK_")
        || sample.contains("vmk_Bool")
        || sample.contains("vmk_uint")
        || sample.contains("vmk_Uplink")
        || sample.contains("vmk_Device")
}

/// Extract with custom options (supports tolerant mode)
pub fn extract_with_options(
    source: &str,
    file_path: &Path,
    options: &ExtractionOptions,
) -> Result<ExtractionResult, ParserError> {
    // Detect macros from original source (before preprocessing)
    let mut preprocessor = CPreprocessor::new();

    // Add header-resolved types before preprocessing
    for (name, expansion) in &options.header_types {
        preprocessor.add_type(name, expansion);
    }

    let detected_macros: Vec<String> = preprocessor
        .analyze_macros(source)
        .iter()
        .map(|m| m.name.clone())
        .collect();

    // Optionally preprocess the source
    let processed_source = if options.preprocess {
        preprocessor.preprocess(source)
    } else {
        source.to_string()
    };

    let mut parser = Parser::new();
    let language = tree_sitter_c::LANGUAGE.into();
    parser
        .set_language(&language)
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;

    let tree = parser.parse(&processed_source, None).ok_or_else(|| {
        ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string())
    })?;
    // attributes in positions the grammar rejects are blanked (offsets and lines unchanged) when that removes
    // parse errors
    let (processed_source, tree) =
        match codegraph_parser_api::cfamily_attributes::reparse_without_attributes(&processed_source, &tree, &mut parser) {
            Some((text, tree)) => (text, tree),
            None => (processed_source, tree),
        };
    let (processed_source, tree) =
        match codegraph_parser_api::cfamily_attributes::reparse_without_macros(&processed_source, &tree, &mut parser) {
            Some((text, tree)) => (text, tree),
            None => (processed_source, tree),
        };
    let (processed_source, tree) = match codegraph_parser_api::cfamily_recovery::reparse(&processed_source, &tree, &mut parser, false) {
        Some((text, tree)) => (text, tree),
        None => (processed_source, tree),
    };

    let root_node = tree.root_node();
    let has_error = root_node.has_error();
    let error_count = if has_error {
        count_errors(root_node)
    } else {
        0
    };

    // In strict mode, fail on errors
    if has_error && !options.tolerant_mode {
        return Err(ParserError::SyntaxError(
            file_path.to_path_buf(),
            0,
            0,
            format!("Syntax error ({error_count} error nodes)"),
        ));
    }

    let mut ir = CodeIR::new(file_path.to_path_buf());

    let module_name = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    ir.module = Some(ModuleEntity {
        name: module_name,
        path: file_path.display().to_string(),
        language: "c".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    });

    // Visit the AST - the visitor will skip ERROR nodes gracefully
    let mut visitor = CVisitor::new(processed_source.as_bytes());
    visitor.set_extract_calls(options.extract_calls);
    visitor.visit_node(root_node);

    ir.functions = visitor.functions;
    ir.classes = visitor.structs;
    ir.imports = visitor.imports;

    ir.calls = visitor
        .calls
        .into_iter()
        .filter_map(|call| {
            call.caller.map(|caller| {
                let mut rel = CallRelation::new(caller, call.callee, call.line);
                if let (Some(st), Some(fn_name)) = (call.struct_type, call.field_name) {
                    rel = rel.with_vtable(st, fn_name);
                }
                rel
            })
        })
        .collect();

    let entry_points = visitor.entry_points;
    let exported_symbols = visitor.exported_symbols;

    Ok(ExtractionResult {
        ir,
        entry_points,
        exported_symbols,
        error_count,
        is_partial: has_error,
        detected_macros,
    })
}

/// Count ERROR nodes in the syntax tree
fn count_errors(node: tree_sitter::Node) -> usize {
    let mut count = 0;

    if node.is_error() || node.is_missing() {
        count += 1;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        count += count_errors(child);
    }

    count
}

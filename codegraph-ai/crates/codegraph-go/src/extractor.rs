// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds an evidence-returning extraction entry point that recovers
//   from syntax errors via the new recovery reader.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Go source code

use codegraph_parser_api::{CodeIR, ModuleEntity, ParserConfig, ParserError};
use std::path::Path;

use crate::visitor::GoVisitor;


pub(crate) fn extract_with_evidence(
    source: &str,
    file_path: &Path,
    _config: &ParserConfig,
) -> Result<(CodeIR, crate::evidence::Evidence), ParserError> {
    // a syntax error costs what it touches, not the file
    let syntax_error = |line, column| ParserError::SyntaxError(file_path.to_path_buf(), line, column, "Syntax error".to_string());
    let (tree, partial) = match crate::recovery::read(source).ok_or_else(|| syntax_error(0, 0))? {
        Ok(tree) => (tree, None),
        Err(read) => (read.tree, read.partial.then_some(read.error)),
    };
    let root_node = tree.root_node();

    let mut ir = CodeIR::new(file_path.to_path_buf());

    let module_name = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    ir.module = Some(ModuleEntity {
        name: module_name,
        path: file_path.display().to_string(),
        language: "go".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    });

    let mut visitor = GoVisitor::new(source.as_bytes());
    visitor.visit_node(root_node);

    ir.functions = visitor.functions;
    ir.classes = visitor.structs;
    ir.traits = visitor.interfaces;
    ir.imports = visitor.imports;
    ir.calls = visitor.calls;
    ir.type_references = visitor.type_references;
    // declarations without a node of the IR travel as module attributes (see the mapper)
    if let Some(module) = ir.module.as_mut() {
        module.attributes.extend(
            visitor
                .declarations
                .into_iter()
                .map(|d| format!("{}{d}", crate::visitor::DECLARATION_ATTRIBUTE)),
        );
    }

    let mut evidence = crate::evidence::Evidence::collect(root_node, source.as_bytes(), &mut ir);
    evidence.partial = partial;
    evidence.build = build_constraint(source, file_path);
    // (a file of which no declaration is left is a file that was not read)
    if let (Some((row, column)), true) = (partial, ir.functions.is_empty() && ir.classes.is_empty() && ir.traits.is_empty()
        && ir.module.as_ref().is_none_or(|m| m.attributes.is_empty())) {
        return Err(syntax_error(row + 1, column));
    }
    Ok((ir, evidence))
}

/// the build constraint of a file: its `//go:build` line (or `// +build` lines) and the system and architecture
/// its name ends with.
fn build_constraint(source: &str, path: &Path) -> Option<String> {
    const SYSTEMS: &[&str] = &["aix", "android", "darwin", "dragonfly", "freebsd", "hurd", "illumos", "ios", "js", "linux", "nacl", "netbsd", "openbsd", "plan9",
        "solaris", "wasip1", "windows", "zos"];
    const ARCHITECTURES: &[&str] = &["386", "amd64", "arm", "arm64", "loong64", "mips", "mips64", "mips64le", "mipsle", "ppc64", "ppc64le", "riscv64", "s390x", "wasm"];
    let mut parts: Vec<String> = Vec::new();
    for line in source.lines().map(str::trim).take_while(|l| !l.starts_with("package ")) {
        if let Some(written) = line.strip_prefix("//go:build ") {
            parts = vec![written.split_whitespace().collect::<Vec<_>>().join(" ")];
            break;
        }
        if let Some(written) = line.strip_prefix("// +build ") {
            parts.push(written.trim().to_owned());
        }
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let words: Vec<&str> = stem.strip_suffix("_test").unwrap_or(stem).split('_').skip(1).collect();
    match words[..] {
        [.., system, architecture] if SYSTEMS.contains(&system) && ARCHITECTURES.contains(&architecture) => parts.push(format!("{system},{architecture}")),
        [.., last] if SYSTEMS.contains(&last) || ARCHITECTURES.contains(&last) => parts.push(last.to_owned()),
        _ => {}
    }
    (!parts.is_empty()).then(|| parts.join(" ; "))
}

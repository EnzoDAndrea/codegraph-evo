// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds an evidence-returning extraction entry point and
//   pre-processes backslash-prefixed command lines and unparseable backquotes before parsing.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Bash/Shell source code

use codegraph_parser_api::{CodeIR, ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::visitor::BashVisitor;

/// Extract code entities and relationships from Bash source code
pub(crate) fn extract(
    source: &str,
    file_path: &Path,
    _config: &ParserConfig,
) -> Result<CodeIR, ParserError> {
    extract_with_evidence(source, file_path, _config).map(|(ir, _)| ir)
}

pub(crate) fn extract_with_evidence(
    source: &str,
    file_path: &Path,
    _config: &ParserConfig,
) -> Result<(CodeIR, crate::evidence::Evidence), ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;

    // tree-sitter-bash reads a line that starts with `\word` (`\. file`, `\source file`) as more
    // arguments of the previous command; bash runs it as the command `word` (the backslash only suppresses alias
    // expansion). The backslash becomes a blank (same offsets) before parsing.
    let unescaped = escaped_line_commands(source);
    let source = unescaped.as_deref().unwrap_or(source);
    let mut tree = parser.parse(source, None).ok_or_else(|| {
        ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string())
    })?;
    // bash parses the text of a backquote substitution only when
    // it runs; backquotes whose own text does not parse are opaque.
    let opaque;
    let source = if tree.root_node().has_error() {
        opaque = opaque_backquotes(source, &mut parser);
        match opaque.as_deref().and_then(|text| parser.parse(text, None).filter(|t| !t.root_node().has_error()).map(|t| (text, t))) {
            Some((text, t)) => {
                tree = t;
                text
            }
            None => source,
        }
    } else {
        source
    };

    let root_node = tree.root_node();
    if root_node.has_error() {
        return Err(ParserError::SyntaxError(
            file_path.to_path_buf(),
            0,
            0,
            "Syntax error".to_owned(),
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
        language: "bash".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    });

    let mut visitor = BashVisitor::new(source.as_bytes());
    visitor.visit_node(root_node);

    ir.functions = visitor.functions;
    ir.imports = visitor.imports;
    ir.calls = visitor.calls;

    Ok((ir, visitor.evidence))
}

/// the source with the backslash of every line-initial `\word` (after blanks) replaced by a blank;
/// None when there is none.
fn escaped_line_commands(source: &str) -> Option<String> {
    let mut out = source.as_bytes().to_vec();
    let mut changed = false;
    let mut at_line_start = true;
    let mut i = 0;
    while i < out.len() {
        let c = out[i];
        if c == b'\n' {
            at_line_start = true;
        } else if at_line_start && (c == b' ' || c == b'\t') {
        } else {
            if at_line_start && c == b'\\' && out.get(i + 1).is_some_and(|n| n.is_ascii_alphabetic() || *n == b'_' || *n == b'.') {
                out[i] = b' ';
                changed = true;
            }
            at_line_start = false;
        }
        i += 1;
    }
    if changed { String::from_utf8(out).ok() } else { None }
}

/// Backquote substitutions (`` `…` `` up to the next unescaped backquote, outside single
/// quotes, comments and quoted here-documents) whose text does not parse on its own,
/// replaced by spaces (newlines kept). None when there is none.
fn opaque_backquotes(source: &str, parser: &mut Parser) -> Option<String> {
    let b = source.as_bytes();
    let mut regions = Vec::new();
    let (mut i, mut dq) = (0, false);
    let mut heredocs: Vec<(String, bool, bool)> = Vec::new(); // (delimiter, quoted, strip tabs)
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'\'' if !dq => {
                i += 1;
                while i < b.len() && b[i] != b'\'' {
                    i += 1;
                }
                i += 1;
            }
            b'"' => {
                dq = !dq;
                i += 1;
            }
            b'#' if !dq && (i == 0 || b[i - 1].is_ascii_whitespace() || b[i - 1] == b';') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'<' if !dq && b.get(i + 1) == Some(&b'<') && b.get(i + 2) != Some(&b'<') => {
                let mut j = i + 2;
                let strip = b.get(j) == Some(&b'-');
                if strip {
                    j += 1;
                }
                while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
                    j += 1;
                }
                let start = j;
                while j < b.len() && !b[j].is_ascii_whitespace() && !matches!(b[j], b';' | b'|' | b'&' | b')' | b'<' | b'>') {
                    j += 1;
                }
                let word = &source[start..j];
                let quoted = word.contains(['\'', '"', '\\']);
                let delimiter: String = word.chars().filter(|c| !matches!(c, '\'' | '"' | '\\')).collect();
                if !delimiter.is_empty() {
                    heredocs.push((delimiter, quoted, strip));
                }
                i = j;
            }
            b'\n' => {
                i += 1;
                // Here-document bodies start after the line that introduced them.
                for (delimiter, quoted, strip) in std::mem::take(&mut heredocs) {
                    loop {
                        let end = source[i..].find('\n').map(|k| i + k).unwrap_or(b.len());
                        let line = &source[i..end];
                        let line = if strip { line.trim_start_matches('\t') } else { line };
                        let next = (end + 1).min(b.len());
                        if line == delimiter || end >= b.len() {
                            i = next;
                            break;
                        }
                        if !quoted {
                            // backquotes in an unquoted body are substitutions
                            let mut k = i;
                            while k < end {
                                if b[k] == b'\\' {
                                    k += 2;
                                    continue;
                                }
                                if b[k] == b'`' {
                                    if let Some(close) = closing_backquote(b, k + 1) {
                                        regions.push((k + 1, close));
                                        k = close + 1;
                                        continue;
                                    }
                                }
                                k += 1;
                            }
                        }
                        i = next;
                    }
                }
            }
            b'`' => match closing_backquote(b, i + 1) {
                Some(close) => {
                    regions.push((i + 1, close));
                    i = close + 1;
                }
                None => i += 1,
            },
            _ => i += 1,
        }
    }
    let mut out = source.as_bytes().to_vec();
    let mut changed = false;
    for (start, end) in regions {
        let text = &source[start..end];
        if start < end && parser.parse(text, None).is_some_and(|t| t.root_node().has_error()) {
            // `:` (the null command) then spaces: same length, newlines kept.
            for byte in &mut out[start..end] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
            out[start] = b':';
            changed = true;
        }
    }
    // Whole regions (delimited by ASCII backquotes) are replaced, so the text stays UTF-8.
    changed.then(|| String::from_utf8(out).ok()).flatten()
}

fn closing_backquote(b: &[u8], mut k: usize) -> Option<usize> {
    while k < b.len() {
        match b[k] {
            b'\\' => k += 2,
            b'`' => return Some(k),
            _ => k += 1,
        }
    }
    None
}

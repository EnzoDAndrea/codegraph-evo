// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor with a model-based analysis returning an
//   Erlang-specific IR, blanks macro defines before parsing, and replaces the tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Erlang source code

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::model::{analyze, Model};

/// file entity plus the module/functions/sites model.
pub(crate) struct ErlangIR {
    pub module: ModuleEntity,
    pub model: Model,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// the bytes of every `-define(...)` form (from `-define` at
/// the start of a line to the form's end dot: `.` followed by a blank, `%` or the end, outside strings,
/// triple-quoted strings, quoted atoms, `$c` characters, comments and sigils) become blanks; line breaks
/// stay, so positions are unchanged.
///
/// also gives the range of each form.
fn blank_defines(source: &str) -> (String, Vec<(usize, usize)>) {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut forms = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let line_start = i == 0 || bytes[i - 1] == b'\n';
        if line_start && bytes[i..].starts_with(b"-define") {
            let start = i;
            let end = form_end(bytes, i + b"-define".len());
            forms.push((start, end));
            for b in &mut out[start..end] {
                if *b != b'\n' && *b != b'\r' {
                    *b = b' ';
                }
            }
            i = end;
        } else {
            // outside a form start: skip literals and comments whole, so a `-define` line inside a
            // string (test data holding Erlang source) is not taken for a form
            i = skip_token(bytes, i);
        }
    }
    (String::from_utf8(out).unwrap_or_else(|_| source.to_string()), forms)
}

/// The index just past the end dot of the form whose scan starts at `i` (or the end of the input).
fn form_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() {
        if b[i] == b'.' && b.get(i + 1).is_none_or(|c| c.is_ascii_whitespace() || *c == b'%') {
            return i + 1;
        }
        i = skip_token(b, i);
    }
    b.len()
}

/// The index after the lexical unit at `i`: a comment, a `$c` character, a string, a triple-quoted
/// string, a quoted atom, a sigil, or one byte.
fn skip_token(b: &[u8], i: usize) -> usize {
    match b[i] {
        b'%' => b[i..].iter().position(|c| *c == b'\n').map_or(b.len(), |p| i + p),
        b'$' => (i + if b.get(i + 1) == Some(&b'\\') { 3 } else { 2 }).min(b.len()),
        b'"' if b[i..].starts_with(b"\"\"\"") => {
            // triple-quoted string: up to a line whose content is `"""`
            let mut j = i + 3;
            while j < b.len() && !(b[j..].starts_with(b"\"\"\"") && b[..j].iter().rev().take_while(|c| **c != b'\n').all(|c| *c == b' ' || *c == b'\t')) {
                j += 1;
            }
            (j + 3).min(b.len())
        }
        b'"' | b'\'' => quoted_end(b, i + 1, b[i], true),
        b'~' if i + 1 < b.len() => {
            // sigil: `~`, an optional letter, a delimiter; upper-case letters are verbatim
            let (letter, at) = if b[i + 1].is_ascii_alphabetic() { (Some(b[i + 1]), i + 2) } else { (None, i + 1) };
            if b[at.min(b.len())..].starts_with(b"\"\"\"") {
                // triple-quoted sigil string (`~b"""`)
                return skip_token(b, at);
            }
            let close = match b.get(at) {
                Some(b'(') => Some(b')'),
                Some(b'[') => Some(b']'),
                Some(b'{') => Some(b'}'),
                Some(b'<') => Some(b'>'),
                Some(c @ (b'"' | b'\'' | b'/' | b'|' | b'`' | b'#')) => Some(*c),
                _ => None,
            };
            match close {
                Some(close) => quoted_end(b, at + 1, close, !letter.is_some_and(|l| l.is_ascii_uppercase())),
                None => i + 1,
            }
        }
        _ => i + 1,
    }
}

/// The index just past the closing `close` byte of a quoted text starting at `i`.
fn quoted_end(b: &[u8], mut i: usize, close: u8, escapes: bool) -> usize {
    while i < b.len() {
        if escapes && b[i] == b'\\' {
            i += 2;
            continue;
        }
        if b[i] == close {
            return i + 1;
        }
        i += 1;
    }
    b.len()
}

/// Extract code entities and relationships from Erlang source code
pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<ErlangIR, ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_erlang::LANGUAGE.into())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;
    // `-define` bodies are token sequences; the grammar sees them as blanks (same length,
    // the model reads the original text)
    let (text, defines) = blank_defines(source);
    let tree = parser
        .parse(&text, None)
        .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
    let mut model = analyze(tree.root_node(), source.as_bytes());
    // the text of a macro, when it is an expression the grammar reads
    for (start, end) in defines {
        let form = &source[start..end];
        let directive = |l: &&str, names: &[&str]| names.iter().any(|n| l.starts_with(n));
        let opened = source[..start].lines().filter(|l| directive(l, &["-ifdef", "-ifndef", "-if("])).count();
        let closed = source[..start].lines().filter(|l| directive(l, &["-endif"])).count();
        if let Some(tree) = parser.parse(form, None) {
            model.defines.extend(crate::model::define(tree.root_node(), form.as_bytes(), model.module.as_deref(), opened > closed));
        }
    }
    // The file node keeps the module name (`-module(Name).`, else the file stem).
    let name = model
        .module
        .clone()
        .unwrap_or_else(|| file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string());
    let module = ModuleEntity {
        name,
        path: file_path.display().to_string(),
        language: "erlang".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(ErlangIR { module, model, source: source.to_string() })
}

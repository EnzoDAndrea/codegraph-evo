// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! a Go source the grammar does not read as a whole.
use codegraph_parser_api::recovery::{self, Recovered, Syntax};
use tree_sitter::{Parser, Tree};

const SYNTAX: Syntax = Syntax { item, repairs: new_expressions };

fn item(line: &str) -> bool {
    ["package", "import", "func", "type", "var", "const"].iter()
        .any(|k| line.strip_prefix(k).is_some_and(|r| r.starts_with([' ', '\t', '(', '"', '`'])))
}

/// The tree of a source, or of what can be read of it.
pub(crate) fn read(source: &str) -> Option<Result<Tree, Recovered>> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_go::LANGUAGE.into()).ok()?;
    recovery::read(&mut parser, source, &SYNTAX)
}

/// Go 1.26 allows `new(expression)`, the grammar only `new(Type)`. Read as a call of an ordinary function
/// (`nev`), the argument is an expression; the callee keeps the name written in the source. The same for a function of the
/// program named `make`.
fn new_expressions(parser: &mut Parser, source: &str) -> Vec<(usize, String)> {
    let bytes = source.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
    let mut out = Vec::new();
    for (name, read) in [("new", "nev"), ("make", "mako")] {
        for (at, _) in source.match_indices(name) {
            let after = at + name.len();
            // (a method or a function of another package of that name is a call already)
            if at > 0 && word(bytes[at - 1]) || source[..at].trim_end().ends_with('.') || bytes.get(after).is_some_and(|b| word(*b)) {
                continue;
            }
            let Some(open) = (after..bytes.len()).find(|&i| !matches!(bytes[i], b' ' | b'\t')).filter(|&i| bytes[i] == b'(') else { continue };
            let Some(end) = argument_end(bytes, open) else { continue };
            let written = format!("type x {}\n", source[open + 1..end].trim());
            if !source[open + 1..end].trim().is_empty() && parser.parse(&written, None).is_some_and(|t| t.root_node().has_error()) {
                out.push((at, read.to_owned()));
            }
        }
    }
    out
}

/// Where the first argument of the call opened at `open` ends, outside strings, runes and comments.
fn argument_end(bytes: &[u8], open: usize) -> Option<usize> {
    let (mut depth, mut i) = (0usize, open);
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            b',' if depth == 1 => return Some(i),
            quote @ (b'"' | b'\'') => {
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    if bytes[i] == b'\n' {
                        return None;
                    }
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'`' => i = (i + 1..bytes.len()).find(|&k| bytes[k] == b'`')?,
            b'/' if bytes.get(i + 1) == Some(&b'/') => i = (i..bytes.len()).find(|&k| bytes[k] == b'\n')?,
            b'/' if bytes.get(i + 1) == Some(&b'*') => i = (i + 3..bytes.len()).find(|&k| bytes[k] == b'/' && bytes[k - 1] == b'*')?,
            _ => {}
        }
        i += 1;
    }
    None
}

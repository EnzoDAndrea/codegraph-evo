// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! a Rust source the grammar does not read as a whole.
use codegraph_parser_api::recovery::{self, Recovered, Syntax};
use tree_sitter::{Parser, Tree};

const SYNTAX: Syntax = Syntax { item, repairs };

fn item(line: &str) -> bool {
    line.starts_with("#[") || line.starts_with("#![") || line.starts_with("macro_rules!")
        || ["pub", "fn", "struct", "enum", "union", "impl", "trait", "mod", "use", "const", "static", "type", "unsafe", "async", "extern", "default", "auto"].iter()
            .any(|k| line.strip_prefix(k).is_some_and(|r| r.starts_with([' ', '(', '<'])))
}

/// Correct code the grammar does not read: `try!(…)` of the 2015 edition (read as `dbg!(…)`, which evaluates its argument too) and
/// a lint attribute on an expression.
fn repairs(_: &mut Parser, source: &str) -> Vec<(usize, String)> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    for (at, _) in source.match_indices("try!") {
        if at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || matches!(bytes[at - 1], b'_' | b'#')) {
            out.push((at, "dbg!".to_owned()));
        }
    }
    for lint in ["#[allow(", "#[expect("] {
        for (at, _) in source.match_indices(lint) {
            let Some(end) = source[at..].find(")]").map(|i| at + i + 2).filter(|e| !source[at..*e].contains('\n')) else { continue };
            out.push((at, " ".repeat(end - at)));
        }
    }
    out
}

/// The tree of a source, or of what can be read of it.
pub(crate) fn read(source: &str) -> Option<Result<Tree, Recovered>> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_rust::LANGUAGE.into()).ok()?;
    recovery::read(&mut parser, source, &SYNTAX)
}

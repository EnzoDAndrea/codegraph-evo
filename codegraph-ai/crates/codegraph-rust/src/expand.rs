// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! group V2,: the parts
//! of a declarative `macro_rules!` expansion that need the Rust grammar. The server substitutes the metavariables of
//! the selected rule (`rust_bindings`) and reads the text it obtains here: the call sites, the macro invocations it
//! contains (with their token shape, to select their rule in turn), the names it binds or declares and whether it has
//! `use`/`mod`/`extern crate` items. Also the shape of an invocation's token tree, shared
//! with the visitor.

use serde_json::{json, Value};
use std::collections::HashSet;
use tree_sitter::Node;

/// std/core/alloc macros that evaluate their (expression) arguments (as the visitor's list).
pub const EVALUATING_MACROS: &[&str] = &[
    "assert", "assert_eq", "assert_ne", "debug_assert", "debug_assert_eq", "debug_assert_ne", "dbg", "eprint", "eprintln",
    "format", "format_args", "panic", "print", "println", "todo", "unimplemented", "unreachable", "vec", "write", "writeln",
    "matches", "assert_matches", "debug_assert_matches",
];
/// Macros whose arguments after the first are patterns: only the first is an expression.
pub const PATTERN_MACROS: &[&str] = &["matches", "assert_matches", "debug_assert_matches"];

/// Where a macro invocation is: its expansion is read as items, statements, an expression, or (the arguments of an
/// evaluating std macro) a list of expressions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Position {
    Item,
    Stmt,
    Expr,
    Args,
}

/// A call site of an expansion: the callee path (without whitespace) and the byte offset of its first character.
#[derive(Clone, Debug)]
pub struct Call {
    pub callee: String,
    pub at: usize,
}

/// A macro invocation of an expansion (not inside another invocation's token tree).
#[derive(Clone, Debug)]
pub struct Invocation {
    /// last path segment of the macro name, and the whole path
    pub name: String,
    pub path: String,
    pub position: Position,
    /// `{toks, ext, lines}` as `token_tree_shape` (Null: not readable) and the byte ranges of its top-level tokens
    pub shape: Value,
    pub ranges: Vec<(usize, usize)>,
    /// byte range of the token tree's content (inside the delimiters)
    pub args: (usize, usize),
}

#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub calls: Vec<Call>,
    pub invocations: Vec<Invocation>,
    /// names bound by patterns or declared as items
    pub bound: HashSet<String>,
    /// a `use`, `mod` or `extern crate` item
    pub blocked: bool,
}

fn parser() -> Option<tree_sitter::Parser> {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_rust::LANGUAGE.into()).ok()?;
    Some(parser)
}

fn find_kind<'t>(node: Node<'t>, kind: &str, start: usize) -> Option<Node<'t>> {
    if node.kind() == kind && node.start_byte() == start {
        return Some(node);
    }
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).find_map(|c| find_kind(c, kind, start));
    found
}

/// the top-level tokens of a token tree (`[class, text]`, class
/// `w` word, `p` punctuation, `l` literal, `g(`/`g[`/`g{` a delimited group; text None for a literal over 64 bytes),
/// the line of each token and, per position, the end (exclusive) of the shortest prefix ending before a top-level
/// `,`/`;`/`=>` or at the end that parses as one expression (-1: none): first at the start and after each separator
/// (128 parses), then at the other positions (another 128). None over 256 tokens or with a repetition/metavariable.
pub fn token_tree_shape(tree: Node, source: &[u8]) -> (Value, Vec<(usize, usize)>) {
    let mut c = tree.walk();
    // (a comment is no token; a doc comment is an attribute)
    let kids: Vec<Node> = tree.children(&mut c)
        .filter(|k| !k.kind().ends_with("_comment") || k.utf8_text(source).is_ok_and(|t| ["///", "//!", "/**", "/*!"].iter().any(|d| t.starts_with(d)) && !t.starts_with("////")))
        .collect();
    if kids.len() < 2 || kids.len() - 2 > 256 {
        return (Value::Null, Vec::new());
    }
    let mut toks = Vec::new();
    let mut ranges = Vec::new();
    let mut lines = Vec::new();
    for k in &kids[1..kids.len() - 1] {
        let text = k.utf8_text(source).unwrap_or("").to_owned();
        let class = match k.kind() {
            "token_tree" => format!("g{}", &text[..1]),
            "token_repetition" | "metavariable" => return (Value::Null, Vec::new()),
            kind if kind.ends_with("_literal") => "l".to_owned(),
            _ if !text.is_empty() && (text.starts_with(|c: char| c.is_alphabetic() || c == '_') && text.chars().all(|c| c.is_alphanumeric() || c == '_')) => "w".to_owned(),
            _ if text.starts_with("r#") && text.len() > 2 => "w".to_owned(),
            _ => "p".to_owned(),
        };
        let shown = if class == "l" && text.len() > 64 { Value::Null } else { Value::from(text) };
        toks.push(json!([class, shown]));
        ranges.push((k.start_byte(), k.end_byte()));
        lines.push(k.start_position().row + 1);
    }
    let separator = |i: usize| toks[i][0] == "p" && matches!(toks[i][1].as_str(), Some("," | ";" | "=>"));
    let n = toks.len();
    let mut ext = vec![Value::Null; n];
    let Some(mut parser) = parser() else { return (Value::Null, Vec::new()) };
    let ends: Vec<usize> = (0..n).filter(|&i| separator(i)).chain(std::iter::once(n)).collect();
    let first: Vec<usize> = std::iter::once(0).chain((0..n).filter(|&i| separator(i)).map(|i| i + 1)).collect();
    // then the positions after a non-separator token (`$a:ident = $e:expr`)
    let other: Vec<usize> = (1..n).filter(|&i| !first.contains(&i)).collect();
    for (starts, budget) in [(first, 128usize), (other, 128usize)] {
        let mut budget = budget;
        for start in starts {
            if start >= n || separator(start) {
                continue;
            }
            let mut found = -1i64;
            for &end in ends.iter().filter(|&&e| e > start) {
                if budget == 0 {
                    found = i64::MIN;
                    break;
                }
                budget -= 1;
                let slice = std::str::from_utf8(&source[ranges[start].0..ranges[end - 1].1]).unwrap_or("");
                if slice == "_" {
                    break;
                }
                let buffer = format!("fn a(){{ let _ = {slice}; }}");
                let Some(parsed) = parser.parse(&buffer, None) else { break };
                let prefix = "fn a(){ let _ = ".len();
                let whole = !parsed.root_node().has_error()
                    && find_kind(parsed.root_node(), "let_declaration", "fn a(){ ".len())
                        .and_then(|l| l.child_by_field_name("value"))
                        .is_some_and(|v| v.start_byte() == prefix && v.end_byte() == prefix + slice.len());
                if whole {
                    found = end as i64;
                    break;
                }
            }
            if found != i64::MIN {
                ext[start] = Value::from(found);
            }
        }
    }
    (json!({"toks": toks, "ext": ext, "lines": lines}), ranges)
}

/// Names a pattern binds (every word of its text: a superset).
fn pattern_words(node: Node, source: &[u8], out: &mut HashSet<String>) {
    let text = node.utf8_text(source).unwrap_or("");
    out.extend(text.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|t| !t.is_empty()).map(str::to_owned));
}

/// Whether `node` is the leftmost part of an expression statement or of the tail expression of a block.
fn starts_statement(node: Node) -> bool {
    let mut a = node;
    while let Some(p) = a.parent() {
        if p.start_byte() != node.start_byte() {
            return p.kind() == "block";
        }
        if p.kind() == "expression_statement" {
            return true;
        }
        a = p;
    }
    false
}

fn walk(node: Node, source: &[u8], base: usize, facts: &mut Facts) {
    match node.kind() {
        "macro_invocation" => {
            let path: String = node.child_by_field_name("macro").and_then(|m| m.utf8_text(source).ok()).unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect();
            let name = path.rsplit("::").next().unwrap_or("").to_owned();
            let mut cursor = node.walk();
            let tree = node.children(&mut cursor).find(|c| c.kind() == "token_tree");
            let position = match node.parent().map(|p| p.kind()) {
                Some("expression_statement" | "block") => Position::Stmt,
                Some("source_file" | "declaration_list") => Position::Item,
                // rustc: a `{}` invocation that starts a statement is a statement (`m!{} (x);` is two statements),
                // even when tree-sitter reads it as the start of an expression
                _ if tree.is_some_and(|t| t.utf8_text(source).is_ok_and(|x| x.starts_with('{'))) && starts_statement(node) => Position::Stmt,
                _ => Position::Expr,
            };
            let (shape, ranges, args) = match tree {
                Some(t) => {
                    let (shape, ranges) = token_tree_shape(t, source);
                    let ranges = ranges.into_iter().map(|(s, e)| (s - base, e - base)).collect();
                    (shape, ranges, (t.start_byte() + 1 - base, t.end_byte().saturating_sub(1).max(t.start_byte() + 1) - base))
                }
                None => (Value::Null, Vec::new(), (node.end_byte() - base, node.end_byte() - base)),
            };
            facts.invocations.push(Invocation { name, path, position, shape, ranges, args });
            return;
        }
        "use_declaration" | "mod_item" | "extern_crate_declaration" => facts.blocked = true,
        "macro_definition" => return,
        "call_expression" => {
            let mut function = node.child_by_field_name("function");
            if let Some(f) = function.filter(|f| f.kind() == "generic_function") {
                function = f.child_by_field_name("function");
            }
            if let Some(f) = function.filter(|f| matches!(f.kind(), "identifier" | "scoped_identifier")) {
                let callee: String = f.utf8_text(source).unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect();
                facts.calls.push(Call { callee, at: f.start_byte() - base });
            }
        }
        "function_item" | "struct_item" | "enum_item" | "union_item" | "trait_item" | "type_item" | "const_item" | "static_item" => {
            if let Some(n) = node.child_by_field_name("name") {
                facts.bound.insert(n.utf8_text(source).unwrap_or("").to_owned());
            }
        }
        "parameter" | "let_declaration" | "for_expression" | "let_condition" => {
            if let Some(p) = node.child_by_field_name("pattern") {
                pattern_words(p, source, &mut facts.bound);
            }
        }
        "closure_parameters" | "match_pattern" => pattern_words(node, source, &mut facts.bound),
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk(child, source, base, facts);
    }
}

/// the facts of an expansion `text` read in its position (None: it does not parse).
/// Offsets are relative to `text`.
pub fn analyze(text: &str, position: Position) -> Option<Facts> {
    let (prefix, suffix) = match position {
        Position::Item => ("", ""),
        Position::Stmt => ("fn __cg() {\n", "\n}"),
        Position::Expr => ("fn __cg() { let _ = (\n", "\n); }"),
        Position::Args => ("fn __cg() { [\n", "\n]; }"),
    };
    let buffer = format!("{prefix}{text}{suffix}");
    let mut parser = parser()?;
    let parsed = parser.parse(&buffer, None)?;
    let root = parsed.root_node();
    if root.has_error() {
        return None;
    }
    let mut facts = Facts::default();
    let base = prefix.len();
    if position == Position::Item {
        walk(root, buffer.as_bytes(), base, &mut facts);
    } else {
        // the wrapper function's body only
        let body = root.named_child(0).and_then(|f| f.child_by_field_name("body"))?;
        let mut cursor = body.walk();
        for child in body.children(&mut cursor) {
            if child.start_byte() >= base && child.end_byte() <= base + text.len() {
                walk(child, buffer.as_bytes(), base, &mut facts);
            } else {
                // `let _ = ( … );` / `[ … ];`: descend to the text's nodes
                walk_inside(child, buffer.as_bytes(), base, text.len(), &mut facts);
            }
        }
    }
    Some(facts)
}

fn walk_inside(node: Node, source: &[u8], base: usize, len: usize, facts: &mut Facts) {
    if node.start_byte() >= base && node.end_byte() <= base + len && node.start_byte() < node.end_byte() {
        walk(node, source, base, facts);
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.end_byte() > base && child.start_byte() < base + len {
            walk_inside(child, source, base, len, facts);
        }
    }
}

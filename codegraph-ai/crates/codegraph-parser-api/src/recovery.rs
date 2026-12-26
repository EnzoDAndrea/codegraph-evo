// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! a source with a syntax error keeps what can be
//! read.
//!
//! The parsers and the resolvers read trees without errors. Instead of teaching each of them what an `ERROR` node may hide, the
//! smallest pieces the grammar does not read are replaced, with the same length and on the same lines, until the rest is a
//! correct program: an expression by a name nothing declares, a statement by blanks (a declaration keeps the names it binds, so
//! that they still hide the outer ones), an item as the last resort. What is left has the offsets, the lines and the columns of
//! the file, and no call is read from a piece whose structure is unknown.
use std::ops::Range;
use tree_sitter::{Node, Parser, Tree};

/// What the recovery must know of a language.
pub struct Syntax {
    /// A line at the first column that starts an item (`func f() {`, `impl T {`).
    pub item: fn(&str) -> bool,
    /// Correct code the grammar does not know: same-length replacements (offset, text) that make it readable. The names in the
    /// file stay the ones of the source: the replaced text is only what the tree is read from.
    pub repairs: fn(&mut Parser, &str) -> Vec<(usize, String)>,
}

/// A source read in spite of its syntax errors.
pub struct Recovered {
    pub tree: Tree,
    /// The text the tree was read from: as long as the source, line by line.
    pub text: String,
    /// Something was left out (false when repairs of the grammar were enough).
    pub partial: bool,
    /// Row and column (0-based) of the first piece left out.
    pub error: (usize, usize),
}

/// The bytes the recovery of one file may parse: a large generated file with many errors gives up instead of taking minutes.
const BUDGET: usize = 48 * 1024 * 1024;
const MAX_ERRORS: usize = 64;
const MAX_DEPTH: usize = 12;

/// The tree of `source`; when it has syntax errors, the tree of what can be read of it. None when nothing can be told apart.
pub fn read(parser: &mut Parser, source: &str, syntax: &Syntax) -> Option<Result<Tree, Recovered>> {
    let tree = parser.parse(source, None)?;
    if !tree.root_node().has_error() {
        return Some(Ok(tree));
    }
    recover(parser, source, &tree, syntax).map(Err)
}

/// See [`read`]; `tree` is the tree of `source`, with errors.
pub fn recover(parser: &mut Parser, source: &str, tree: &Tree, syntax: &Syntax) -> Option<Recovered> {
    if !tree.root_node().has_error() {
        return None;
    }
    let mut reader = Reader { parser, left: BUDGET };
    let mut text = source.to_owned();
    for (offset, replacement) in (syntax.repairs)(reader.parser, source) {
        text.replace_range(offset..offset + replacement.len(), &replacement);
    }
    let whole = text.clone();
    let mut partial = false;
    let mut read = reader.parse(&text)?;
    if read.root_node().has_error() {
        partial = true;
        let mut pieces = items(&text, &read, syntax);
        let mut touched = Vec::new();
        for piece in pieces.drain(..) {
            if reader.clean(&text[piece.clone()]) {
                continue;
            }
            let settled = reader.settle(&text[piece.clone()], 0);
            text.replace_range(piece.clone(), &settled);
            touched.push(piece);
        }
        read = reader.parse(&text)?;
        if read.root_node().has_error() {
            // (a piece readable alone but not where it stands)
            for piece in touched {
                let blanks = blank(&text[piece.clone()]);
                text.replace_range(piece, &blanks);
            }
            read = reader.parse(&text)?;
            if read.root_node().has_error() {
                return None;
            }
        }
    }
    debug_assert_eq!(text.len(), source.len());
    // (nothing but blanks is not a source that was read)
    if read.root_node().named_child_count() == 0 {
        return None;
    }
    // (the error is where the first piece left out starts: the grammar may report one that began long before)
    let at = whole.bytes().zip(text.bytes()).position(|(a, b)| a != b).unwrap_or(0);
    let start = whole.as_bytes()[..at].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let error = (whole.as_bytes()[..at].iter().filter(|b| **b == b'\n').count(), at - start);
    Some(Recovered { tree: read, text, partial, error })
}

struct Reader<'a> {
    parser: &'a mut Parser,
    left: usize,
}

impl Reader<'_> {
    fn parse(&mut self, text: &str) -> Option<Tree> {
        self.parser.parse(text, None)
    }

    /// The text is a correct program, as far as the budget lets it be known.
    fn clean(&mut self, text: &str) -> bool {
        if self.left < text.len() {
            return false;
        }
        self.left -= text.len();
        self.parse(text).is_some_and(|t| !t.root_node().has_error())
    }

    /// A readable text in place of `piece`, blanks if there is none.
    fn settle(&mut self, piece: &str, depth: usize) -> String {
        let nodes = self.by_nodes(piece);
        if nodes.as_deref().is_some_and(|text| lost_lines(piece, text) <= 1) {
            return nodes.unwrap_or_default();
        }
        // (an error that hides several lines: the way that keeps more of them)
        let blocks = self.by_blocks(piece, depth);
        let best = [nodes, blocks].into_iter().flatten().min_by_key(|text| lost_lines(piece, text));
        if let Some(text) = best {
            return text;
        }
        if let Some(text) = declaration_without_value(piece) {
            if self.clean(&text) {
                return text;
            }
        }
        blank(piece)
    }

    /// Replaces, error by error, the smallest expression or simple statement around it.
    fn by_nodes(&mut self, piece: &str) -> Option<String> {
        let mut text = piece.to_owned();
        for _ in 0..MAX_ERRORS {
            if self.left < text.len() {
                return None;
            }
            self.left -= text.len();
            let tree = self.parse(&text)?;
            if !tree.root_node().has_error() {
                return Some(text);
            }
            let error = first_error_node(tree.root_node())?;
            let mut tried: Option<Range<usize>> = None;
            let mut next = None;
            let mut node = Some(error);
            while let Some(n) = node {
                // (what holds a block is taken apart by `by_blocks`)
                if n.parent().is_none() || holds_block(n) {
                    break;
                }
                let range = n.byte_range();
                if !range.is_empty() && tried.as_ref() != Some(&range) {
                    for replacement in replacements(n, &text[range.clone()]) {
                        let mut candidate = text.clone();
                        candidate.replace_range(range.clone(), &replacement);
                        if self.passes(&candidate, range.end) {
                            next = Some(candidate);
                            break;
                        }
                    }
                    if next.is_some() {
                        break;
                    }
                    tried = Some(range);
                }
                node = n.parent();
            }
            text = next?;
        }
        None
    }

    /// Everything up to `end` is readable.
    fn passes(&mut self, text: &str, end: usize) -> bool {
        if self.left < text.len() {
            return false;
        }
        self.left -= text.len();
        self.parse(text).is_some_and(|t| first_error(t.root_node()).is_none_or(|e| e.start >= end))
    }

    /// Takes a piece apart by its indentation: the lines at its own level hold the inner ones, which are given back one by one
    /// as long as the whole stays readable.
    fn by_blocks(&mut self, piece: &str, depth: usize) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        let lines = lines(piece);
        let base = lines.iter().filter_map(|l| indentation(&piece[l.clone()])).min()?;
        let mut runs: Vec<Range<usize>> = Vec::new();
        for line in &lines {
            match indentation(&piece[line.clone()]) {
                Some(i) if i > base => match runs.last_mut().filter(|r| r.end == line.start) {
                    Some(run) => run.end = line.end,
                    None => runs.push(line.clone()),
                },
                Some(_) => {}
                None => {
                    if let Some(run) = runs.last_mut().filter(|r| r.end == line.start) {
                        run.end = line.end;
                    }
                }
            }
        }
        if runs.is_empty() {
            return self.lines_apart(piece, &lines, depth);
        }
        let mut text = piece.to_owned();
        for run in &runs {
            let blanks = blank(&piece[run.clone()]);
            text.replace_range(run.clone(), &blanks);
        }
        // (`} garbage`: the line that closes the block keeps what closes it)
        if let Some(short) = closed_short(&text) {
            if !self.clean(&text) && self.clean(&short) {
                text = short;
            }
        }
        if !self.clean(&text) {
            // the closing brace is missing: it takes the place of the last character
            let last = runs.last_mut()?;
            let at = last.start + piece[last.clone()].trim_end().char_indices().last().map(|(i, _)| i)?;
            let mut closed = text.clone();
            closed.replace_range(at..at + 1, "}");
            if binds(&text) || !piece[..runs[0].start].trim_end().ends_with('{') {
                if !self.clean(&closed) {
                    return self.lines_apart(piece, &lines, depth);
                }
                text = closed;
                runs.last_mut()?.end = at;
            } else {
                // (or, around statements, the lines that open and close the block are left out: they bind no name)
                text = blank(piece);
            }
        }
        let segments: Vec<Range<usize>> = runs.iter().flat_map(|run| segments(piece, run)).collect();
        self.give_back(&mut text, piece, &segments, depth);
        Some(text)
    }

    /// Lines of one level that are not readable together: each is kept if it is readable with the others.
    fn lines_apart(&mut self, piece: &str, lines: &[Range<usize>], depth: usize) -> Option<String> {
        let full: Vec<Range<usize>> = lines.iter().filter(|l| !piece[(*l).clone()].trim().is_empty()).cloned().collect();
        // (a piece that opens or closes a block at its own level is one thing)
        if full.len() < 2 || binds(piece) || full.iter().any(|l| piece[l.clone()].trim_end().ends_with(['{', '(', '['])) {
            return None;
        }
        let mut text = blank(piece);
        self.give_back(&mut text, piece, &full, depth);
        Some(text)
    }

    fn give_back(&mut self, text: &mut String, piece: &str, segments: &[Range<usize>], depth: usize) {
        if segments.is_empty() {
            return;
        }
        let mut candidate = text.clone();
        for s in segments {
            candidate.replace_range(s.clone(), &piece[s.clone()]);
        }
        if self.clean(&candidate) {
            *text = candidate;
            return;
        }
        if let [one] = segments {
            let settled = self.settle(&piece[one.clone()], depth + 1);
            let mut candidate = text.clone();
            candidate.replace_range(one.clone(), &settled);
            if self.clean(&candidate) {
                *text = candidate;
            }
            return;
        }
        let (left, right) = segments.split_at(segments.len() / 2);
        self.give_back(text, piece, left, depth);
        self.give_back(text, piece, right, depth);
    }
}

/// The pieces between the lines that start an item, the text before the first one included.
fn items(text: &str, tree: &Tree, syntax: &Syntax) -> Vec<Range<usize>> {
    let mut starts = vec![0];
    for line in lines(text) {
        if line.start == 0 || !(syntax.item)(&text[line.clone()]) {
            continue;
        }
        // (a line of a string or of a comment starts nothing)
        let inside = tree.root_node().descendant_for_byte_range(line.start, line.start + 1).is_some_and(|n| {
            n.start_byte() < line.start && (n.kind().contains("string") || n.kind().contains("comment"))
        });
        if !inside {
            starts.push(line.start);
        }
    }
    let ends = starts.iter().skip(1).copied().chain(std::iter::once(text.len())).collect::<Vec<_>>();
    starts.into_iter().zip(ends).map(|(from, to)| from..to).filter(|r| !r.is_empty()).collect()
}

/// The lines of a text, with their line breaks.
fn lines(text: &str) -> Vec<Range<usize>> {
    let mut at = 0;
    text.split_inclusive('\n').map(|l| {
        let line = at..at + l.len();
        at += l.len();
        line
    }).collect()
}

/// The blanks before the first character of a line; None for a blank line.
fn indentation(line: &str) -> Option<usize> {
    (!line.trim().is_empty()).then(|| line.len() - line.trim_start().len())
}

/// The text with its last line, when it closes a block, cut after what closes it.
fn closed_short(text: &str) -> Option<String> {
    let start = text.trim_end().rfind('\n')? + 1;
    let line = text[start..].trim_end();
    let from = line.len() - line.trim_start().len();
    let closers = line[from..].chars().take_while(|c| matches!(c, '}' | ')' | ']' | ';' | ',')).count();
    let end = start + from + closers;
    (closers > 0 && end < start + line.len()).then(|| format!("{}{}{}", &text[..end], blank(&text[end..start + line.len()]), &text[start + line.len()..]))
}

/// The lines of `source` that are not in `text` as they were written.
fn lost_lines(source: &str, text: &str) -> usize {
    source.lines().zip(text.lines()).filter(|(a, b)| a != b).count()
}

/// The statements of a run of lines: each starts at the smallest indentation, with the lines that go on (`} else {`, `)`).
fn segments(piece: &str, run: &Range<usize>) -> Vec<Range<usize>> {
    let all: Vec<Range<usize>> = lines(&piece[run.clone()]).into_iter().map(|l| run.start + l.start..run.start + l.end).collect();
    let Some(base) = all.iter().filter_map(|l| indentation(&piece[l.clone()])).min() else { return Vec::new() };
    let mut out: Vec<Range<usize>> = Vec::new();
    for line in all {
        let written = piece[line.clone()].trim_start();
        let starts = indentation(&piece[line.clone()]) == Some(base) && !written.starts_with(['}', ')', ']', '.']);
        match out.last_mut() {
            Some(last) if !starts => last.end = line.end,
            _ => out.push(line),
        }
    }
    out
}

/// Whether lines introduce names for the lines they hold: without them these names would be read as others.
fn binds(text: &str) -> bool {
    let words = |w: &str| text.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|x| x == w);
    text.contains(":=") || text.contains('|') || text.contains("=>")
        || ["let", "for", "range", "func", "fn", "match", "switch", "select", "case", "impl", "trait", "mod", "struct", "enum", "type", "interface", "var", "const", "macro_rules"]
            .iter().any(|w| words(w))
}

fn blank(text: &str) -> String {
    // (byte by byte: a character of more bytes becomes as many blanks)
    text.bytes().map(|b| if matches!(b, b'\n' | b'\r') { b as char } else { ' ' }).collect()
}

/// A name nothing declares, as long as `text`, at the end of its last line.
fn placeholder(text: &str) -> Option<String> {
    let start = text.rfind('\n').map_or(0, |i| i + 1);
    let last = &text[start..];
    let lead = last.len() - last.trim_start().len();
    let width = last.len() - lead;
    let name = match width {
        0 => return None,
        1 => "0".to_owned(),
        n => "_".repeat(n),
    };
    Some(format!("{}{}{name}", blank(&text[..start]), blank(&last[..lead])))
}

/// `x := …`, `var x T = …`, `let x: T = …;` with a placeholder for the value: the names stay bound.
fn declaration_without_value(text: &str) -> Option<String> {
    let written = text.trim_start();
    let keyword = ["let ", "var ", "const ", "static ", "pub const ", "pub static "].iter().any(|k| written.starts_with(k));
    let bytes = text.as_bytes();
    let eq = (0..bytes.len()).find(|&i| bytes[i] == b'=' && bytes.get(i + 1) != Some(&b'=') && bytes.get(i + 1) != Some(&b'>')
        && (i == 0 || !matches!(bytes[i - 1], b'=' | b'!' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^')))?;
    // `a, b :=`, not `if a :=`
    let short = eq > 0 && bytes[eq - 1] == b':' && text[..eq - 1].split(',').all(|n| !n.trim().is_empty() && !n.trim().contains(char::is_whitespace));
    if !keyword && !short || text[..eq].contains(['{', '\n']) {
        return None;
    }
    let value = &text[eq + 1..];
    let end = value.trim_end().len();
    let body = &value[..end];
    let (body, close) = match body.strip_suffix(';') {
        Some(b) => (b, ";"),
        None => (body, ""),
    };
    Some(format!("{}{}{close}{}", &text[..eq + 1], placeholder(body)?, &value[end..]))
}

/// What may take the place of a node.
fn replacements(n: Node, text: &str) -> Vec<String> {
    let kind = n.kind();
    if !n.is_error() && (kind.ends_with("_statement") || kind.ends_with("_declaration") || kind.ends_with("_item") || kind.ends_with("_spec")) {
        return declaration_without_value(text).into_iter().chain(std::iter::once(blank(text))).collect();
    }
    placeholder(text).into_iter().collect()
}

/// The node is, or directly holds, a block of statements or declarations.
fn holds_block(n: Node) -> bool {
    let block = |k: &str| matches!(k, "block" | "statement_list" | "declaration_list" | "field_declaration_list" | "enum_variant_list" | "match_block");
    if block(n.kind()) {
        return true;
    }
    let mut cursor = n.walk();
    let found = !n.is_error() && n.children(&mut cursor).any(|c| block(c.kind()));
    found
}

fn first_error_node(n: Node) -> Option<Node> {
    if n.is_error() || n.is_missing() {
        return Some(n);
    }
    if !n.has_error() {
        return None;
    }
    let mut cursor = n.walk();
    let children: Vec<Node> = n.children(&mut cursor).collect();
    children.into_iter().find_map(first_error_node)
}

fn first_error(n: Node) -> Option<Range<usize>> {
    first_error_node(n).map(|e| e.byte_range())
}

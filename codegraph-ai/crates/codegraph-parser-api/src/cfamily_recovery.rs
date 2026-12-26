// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! one construct the C and C++ grammars cannot read
//! loses what follows it, sometimes the rest of the file. The constructs met most often are rewritten in place (same offsets and
//! lines) and the text is parsed again; the result is kept only when it has fewer errors, no function more nested in another and
//! every function definition that was read whole still whole.
//!
//! - a macro of the repository with a declaration among its arguments, used as a statement: `TRY_ASSIGN(auto mode, parse(v));`
//!   is read `auto mode; parse(v);`;
//! - `typename T::type{}`, `typename T::type()` as an expression (C++): read without `typename`;
//! - `#if __has_include(<x.h>)`: read as a true condition;
//! - C: what `#ifdef __cplusplus` holds (`extern "C" {`), written for another language: blanked;
//! - C: a type written with a macro, `STACK_OF(X509) *chain`: read as one name;
//! - a macro that stands for a loop, `LIST_FOREACH(e, list, next) …`: read as `while (…)`;
//! - macros for `try` and `catch`, `LIB_TRY { … } LIB_CATCH(x)`: read as the block alone;
//! - `#if A static #endif` before a declaration: read without the directives;
//! - `#if A int f(int x) #else int f(long x) #endif {`: read with the first header;
//! - `template <…>` before `#if A f(…) {…} #else f(…) {…} #endif` (C++): read inside the first branch;
//! - groups among the elements of an initializer: read without the directives;
//! - an `#if` group that cuts an expression, a statement or the head of a class: read as its first branch.
use crate::cfamily_attributes::{balanced, directive_end, macro_convention, significant_tokens, structure, Structure};
use tree_sitter::{Node, Parser, Tree};

/// One rewriting: byte ranges to blank and single bytes to replace.
#[derive(Clone, Default)]
struct Edit {
    blank: Vec<(usize, usize)>,
    set: Vec<(usize, u8)>,
}

const GROUPS: usize = 12;

/// The text the grammar reads better than `source`, with its tree.
pub fn reparse(source: &str, tree: &Tree, parser: &mut Parser, cpp: bool) -> Option<(String, Tree)> {
    if !tree.root_node().has_error() {
        return None;
    }
    let mut functions = Parser::new();
    functions.set_language(&tree.language()).ok()?;
    let mut text = source.to_owned();
    let mut read = structure(tree.root_node(), source.as_bytes());
    let mut best: Option<Tree> = None;
    let mut attempt = |text: &mut String, read: &mut Structure, edit: &Edit| -> Option<Tree> {
        let mut bytes = text.as_bytes().to_vec();
        for (start, end) in &edit.blank {
            for c in &mut bytes[*start..*end] {
                if *c != b'\n' && *c != b'\r' {
                    *c = b' ';
                }
            }
        }
        for (at, c) in &edit.set {
            bytes[*at] = *c;
        }
        let masked = String::from_utf8(bytes).ok()?;
        let other = parser.parse(&masked, None)?;
        let after = structure(other.root_node(), masked.as_bytes());
        if after.better_than(read) {
            *text = masked;
            *read = after;
            return Some(other);
        }
        None
    };
    // (by kind: together, then each kind, then one at a time)
    let mut kinds = vec![macro_declarations(source)];
    if cpp {
        kinds.push(typename_expressions(source));
        kinds.push(shared_templates(source).into_iter().map(|t| t.edit).collect());
    } else {
        kinds.push(other_language(source));
        kinds.push(type_macros(source));
    }
    kinds.push(loop_macros(source));
    kinds.push(block_macros(source));
    kinds.push(variable_arguments(source));
    kinds.push(conditional_storage(source));
    kinds.push(conditional_headers(source));
    kinds.push(conditional_elements(source));
    kinds.push(include_conditions(source));
    kinds.retain(|edits| !edits.is_empty());
    let together = |edits: &mut dyn Iterator<Item = &Edit>| {
        edits.fold(Edit::default(), |mut all, e| {
            all.blank.extend(&e.blank);
            all.set.extend(&e.set);
            all
        })
    };
    if !kinds.is_empty() {
        match attempt(&mut text, &mut read, &together(&mut kinds.iter().flatten())) {
            Some(found) => best = Some(found),
            None => {
                let mut left = GROUPS;
                for edits in &kinds {
                    if kinds.len() > 1 && edits.len() > 1 {
                        if let Some(found) = attempt(&mut text, &mut read, &together(&mut edits.iter())) {
                            best = Some(found);
                            continue;
                        }
                    }
                    for edit in edits.iter().take(left) {
                        best = attempt(&mut text, &mut read, edit).or(best);
                    }
                    left = left.saturating_sub(edits.len());
                }
            }
        }
    }
    if read.errors > 0 {
        // each function on its own first: one error in a file wrapped in a group is an error of the whole file
        if let Some(all) = conditionals_by_function(&text, &mut functions) {
            best = attempt(&mut text, &mut read, &all).or(best);
        }
        let mut errors = Vec::new();
        error_ranges(best.as_ref().unwrap_or(tree).root_node(), &mut errors);
        let groups = broken_conditionals(source, &errors);
        for edit in groups.iter().take(if read.errors > 0 { GROUPS } else { 0 }) {
            best = attempt(&mut text, &mut read, edit).or(best);
            if read.errors == 0 {
                break;
            }
        }
    }
    best.map(|tree| (text, tree))
}

/// What is open at a place of the text (`S`) when only the first branch of each group is read: `#if A if (x) { #else if (y) { #endif`
/// opens one brace, not two.
struct Branches<S>(Vec<(S, Option<S>)>);

impl<S: Clone> Branches<S> {
    /// The directive that ends at `at`, met in the state `state`.
    fn directive(&mut self, source: &str, at: usize, state: &mut S) {
        let start = directive_start(source.as_bytes(), at);
        let word: String = source[start..at].trim_start().trim_start_matches('#').trim_start().chars().take_while(char::is_ascii_alphabetic).collect();
        match word.as_str() {
            "if" | "ifdef" | "ifndef" => self.0.push((state.clone(), None)),
            "else" | "elif" | "elifdef" | "elifndef" => {
                if let Some((before, first)) = self.0.last_mut() {
                    first.get_or_insert_with(|| state.clone());
                    *state = before.clone();
                }
            }
            "endif" => {
                if let Some(first) = self.0.pop().and_then(|(_, first)| first) {
                    *state = first;
                }
            }
            _ => {}
        }
    }
}

/// For each function whose groups cut its statements: the groups to read as their first branch, found on the text of the function
/// alone, all together or one at a time.
fn conditionals_by_function(source: &str, parser: &mut Parser) -> Option<Edit> {
    let b = source.as_bytes();
    let mut all = Edit::default();
    let (mut depth, mut list, mut start, mut body, mut groups) = (0i32, 0i32, 0usize, None, false);
    let mut errors_of = |bytes: Vec<u8>| -> Option<usize> {
        let text = String::from_utf8(bytes).ok()?;
        Some(structure(parser.parse(&text, None)?.root_node(), text.as_bytes()).errors)
    };
    let mut previous = (0usize, 0usize, b';');
    let mut branches: Branches<(i32, Option<usize>)> = Branches(Vec::new());
    for token in significant_tokens(b) {
        let (from, to, kind) = token;
        if kind == b'#' {
            let (was, mut state) = (body, (depth, body));
            branches.directive(source, from, &mut state);
            // (a function that starts in one branch and ends in another is left alone)
            if state.1 == was {
                depth = state.0;
            }
        }
        match kind {
            // (the braces of a namespace or of a class hold functions of their own)
            b'{' if body.is_none() => {
                if previous.2 == b')' || previous.2 == b'a' && matches!(&source[previous.0..previous.1], "const" | "noexcept" | "override" | "final") {
                    (body, depth) = (Some(from), 1);
                } else {
                    start = to;
                }
                list = 0;
            }
            b'{' => depth += 1,
            b'}' => {
                depth = (depth - 1).max(0);
                if depth == 0 {
                    if body.take().is_some() && std::mem::take(&mut groups) {
                        let whole = &source[start..to];
                        let errors = errors_of(whole.as_bytes().to_vec()).unwrap_or(0);
                        let edits = if errors > 0 { broken_conditionals(whole, &[(0, to - start)]) } else { Vec::new() };
                        let masked = |edits: &[&Edit]| {
                            let mut bytes = whole.as_bytes().to_vec();
                            for (from, to) in edits.iter().flat_map(|e| &e.blank) {
                                bytes[*from..*to].iter_mut().filter(|c| !matches!(**c, b'\n' | b'\r')).for_each(|c| *c = b' ');
                            }
                            bytes
                        };
                        let together: Vec<&Edit> = edits.iter().collect();
                        let mut best = errors;
                        let mut kept: Vec<&Edit> = Vec::new();
                        for edit in edits.iter().take(GROUPS) {
                            let mut tried = kept.clone();
                            tried.push(edit);
                            if let Some(left) = errors_of(masked(&tried)).filter(|left| *left < best) {
                                (best, kept) = (left, tried);
                                if best == 0 {
                                    break;
                                }
                            }
                        }
                        if best > 0 && errors_of(masked(&together)).is_some_and(|left| left < best) {
                            kept = together;
                        }
                        all.blank.extend(kept.iter().flat_map(|e| &e.blank).map(|(from, to)| (from + start, to + start)));
                    }
                    start = to;
                }
            }
            b'(' if body.is_none() => list += 1,
            b')' if body.is_none() => list = (list - 1).max(0),
            b';' if depth == 0 => {
                start = to;
                list = 0;
            }
            // (a group among the parameters cuts the function too)
            b'#' if depth == 0 && list == 0 => start = to,
            b'#' => groups = true,
            _ => {}
        }
        previous = token;
    }
    (!all.blank.is_empty()).then_some(all)
}

/// The byte ranges of the outermost error and missing nodes.
fn error_ranges(n: Node, out: &mut Vec<(usize, usize)>) {
    if n.is_error() || n.is_missing() {
        out.push((n.start_byte(), n.end_byte()));
        return;
    }
    if n.has_error() {
        let mut c = n.walk();
        let children: Vec<Node> = n.children(&mut c).collect();
        children.into_iter().for_each(|x| error_ranges(x, out));
    }
}

/// `UPPER(type name, expression);` as a statement: `type name; expression;`.
fn macro_declarations(source: &str) -> Vec<Edit> {
    let b = source.as_bytes();
    let tokens = significant_tokens(b);
    let mut out = Vec::new();
    for k in 1..tokens.len().saturating_sub(4) {
        let (start, end, kind) = tokens[k];
        if kind != b'a' || !macro_convention(&source[start..end]) || tokens[k + 1].2 != b'(' || !matches!(tokens[k - 1].2, b';' | b'{' | b'}' | b')') {
            continue;
        }
        let Some(close) = balanced(b, tokens[k + 1].0, b'(', b')') else { continue };
        // the first argument: a type and a name, `auto x`, `const T& x`, `ns::T x`
        let (mut depth, mut comma, mut words, mut other) = (0i32, None, 0, false);
        let mut last = 0u8;
        for t in tokens[k + 2..].iter().take_while(|t| t.0 < close) {
            match t.2 {
                b'(' | b'{' | b'[' => {
                    depth += 1;
                    other = true;
                }
                b')' | b'}' | b']' => depth -= 1,
                b',' if depth == 0 => {
                    comma = Some(t.0);
                    break;
                }
                // (`ns::T`: one word)
                b'a' => words += usize::from(last != b':'),
                b':' | b'<' | b'>' | b'*' | b'&' => {}
                _ => other = true,
            }
            last = t.2;
        }
        if let (Some(comma), true, false, b'a') = (comma, words >= 2, other, last) {
            out.push(Edit { blank: vec![(start, tokens[k + 1].1)], set: vec![(comma, b';'), (close - 1, b' ')] });
        }
    }
    out
}

/// `__has_include(<x>)` in a condition: the grammars do not read it.
fn include_conditions(source: &str) -> Vec<Edit> {
    let mut out = Vec::new();
    let mut at = 0;
    for line in source.split_inclusive('\n') {
        let directive = line.trim_start().strip_prefix('#').is_some_and(|l| l.trim_start().starts_with("if") || l.trim_start().starts_with("elif"));
        if directive {
            let mut from = 0;
            while let Some(i) = line[from..].find("__has_include").map(|i| from + i) {
                let Some(end) = line[i..].find(')').map(|e| i + e + 1) else { break };
                out.push(Edit { blank: vec![(at + i, at + end)], set: vec![(at + i, b'1')] });
                from = end;
            }
        }
        at += line.len();
    }
    out
}

/// The branches of a C file that only C++ compiles.
fn other_language(source: &str) -> Vec<Edit> {
    let b = source.as_bytes();
    // each open group: where its C++ branch starts
    let mut open: Vec<Option<usize>> = Vec::new();
    let mut out = Vec::new();
    for (at, _, kind) in significant_tokens(b) {
        if kind != b'#' {
            continue;
        }
        let start = directive_start(b, at);
        let text: String = source[start..at].trim_start().trim_start_matches('#').trim().split_whitespace().collect::<Vec<_>>().join(" ");
        let word: String = text.chars().take_while(char::is_ascii_alphabetic).collect();
        match word.as_str() {
            "if" | "ifdef" | "ifndef" => {
                let foreign = matches!(text.replace(['(', ')'], " ").split_whitespace().collect::<Vec<_>>()[..], ["ifdef", "__cplusplus"] | ["if", "defined", "__cplusplus"]);
                open.push(foreign.then_some(at));
            }
            "else" | "elif" | "elifdef" | "elifndef" => {
                if let Some(from) = open.last_mut().and_then(Option::take) {
                    out.push(Edit { blank: vec![(from, start)], set: Vec::new() });
                }
            }
            "endif" => {
                if let Some(from) = open.pop().flatten() {
                    out.push(Edit { blank: vec![(from, start)], set: Vec::new() });
                }
            }
            _ => {}
        }
    }
    out
}

/// `va_arg(ap, const char*)`: the type is no expression the grammars read.
fn variable_arguments(source: &str) -> Vec<Edit> {
    let b = source.as_bytes();
    let tokens = significant_tokens(b);
    let mut out = Vec::new();
    for k in 0..tokens.len().saturating_sub(3) {
        if tokens[k].2 != b'a' || &source[tokens[k].0..tokens[k].1] != "va_arg" || tokens[k + 1].2 != b'(' {
            continue;
        }
        let Some(close) = balanced(b, tokens[k + 1].0, b'(', b')') else { continue };
        if let Some(comma) = tokens[k + 2..].iter().take_while(|t| t.0 < close).find(|t| t.2 == b',') {
            out.push(Edit { blank: vec![(comma.0, close - 1)], set: Vec::new() });
        }
    }
    out
}

/// Whether each token is inside the body of a function.
fn in_bodies(source: &str, tokens: &[(usize, usize, u8)]) -> Vec<bool> {
    let mut braces: Vec<bool> = Vec::new();
    let mut previous = (0usize, 0usize, b';');
    let mut out = Vec::with_capacity(tokens.len());
    for token in tokens {
        if token.2 == b'}' {
            braces.pop();
        }
        out.push(braces.last() == Some(&true));
        if token.2 == b'{' {
            let body = previous.2 == b')' || previous.2 == b'a' && matches!(&source[previous.0..previous.1], "const" | "noexcept" | "override" | "final");
            braces.push(body || braces.last() == Some(&true));
        }
        previous = *token;
    }
    out
}

/// `NAME(T) *x` where a declaration may start: `NAME_T_ *x`.
fn type_macros(source: &str) -> Vec<Edit> {
    let tokens = significant_tokens(source.as_bytes());
    let bodies = in_bodies(source, &tokens);
    let mut out = Vec::new();
    for k in 1..tokens.len().saturating_sub(6) {
        let word = |k: usize| &source[tokens[k].0..tokens[k].1];
        if tokens[k].2 != b'a' || !macro_convention(word(k)) || (tokens[k + 1].2, tokens[k + 2].2, tokens[k + 3].2, tokens[k + 4].2) != (b'(', b'a', b')', b'*') {
            continue;
        }
        let first = match tokens[k - 1].2 {
            b';' | b'{' | b'}' | b'#' => true,
            b'a' => matches!(word(k - 1), "const" | "static" | "extern" | "struct"),
            // (a parameter: outside the bodies, where no product is written)
            b'(' | b',' => !bodies[k],
            _ => false,
        };
        let mut m = k + 4;
        while m < tokens.len() && (tokens[m].2 == b'*' || tokens[m].2 == b'a' && matches!(word(m), "const" | "restrict")) {
            m += 1;
        }
        if first && m + 1 < tokens.len() && tokens[m].2 == b'a' && matches!(tokens[m + 1].2, b';' | b'=' | b',' | b')' | b'(' | b'[') {
            // (one name: only where nothing separates its parts)
            if tokens[k].1 == tokens[k + 1].0 && tokens[k + 1].1 == tokens[k + 2].0 && tokens[k + 2].1 == tokens[k + 3].0 {
                out.push(Edit { blank: Vec::new(), set: vec![(tokens[k + 1].0, b'_'), (tokens[k + 3].0, b'_')] });
            }
        }
    }
    out
}

/// A template header written once for the branches of the group that follows it.
pub struct SharedTemplate {
    edit: Edit,
    /// the bytes of `template <…>`
    pub header: (usize, usize),
    /// where the first declaration of each branch after the first one starts
    pub others: Vec<usize>,
}

/// `template <…>` alone before `#if … #else … #endif`: read after the directive, in the first branch.
pub fn shared_templates(source: &str) -> Vec<SharedTemplate> {
    let b = source.as_bytes();
    let tokens = significant_tokens(b);
    let word = |start: usize, end: usize| source[start..end].trim_start().trim_start_matches('#').trim_start().chars().take_while(char::is_ascii_alphabetic).collect::<String>();
    let mut out = Vec::new();
    for k in 0..tokens.len().saturating_sub(3) {
        let (start, end, kind) = tokens[k];
        if kind != b'a' || &source[start..end] != "template" || tokens[k + 1].2 != b'<' {
            continue;
        }
        // the header closes, and the directive is what follows it
        let (mut depth, mut nested, mut m) = (0i32, 0i32, k + 1);
        while m < tokens.len() {
            match tokens[m].2 {
                b'(' => nested += 1,
                b')' => nested -= 1,
                b'<' if nested == 0 => depth += 1,
                b'>' if nested == 0 => depth -= 1,
                b';' | b'{' | b'}' | b'#' => break,
                _ => {}
            }
            if depth == 0 {
                break;
            }
            m += 1;
        }
        if depth != 0 || m + 1 >= tokens.len() || tokens[m + 1].2 != b'#' {
            continue;
        }
        let (close, directive_to) = (tokens[m].1, tokens[m + 1].0);
        let line = directive_start(b, directive_to);
        let Some(directive) = source[line..directive_to].find('#').map(|i| line + i) else { continue };
        // (the directive goes where the header starts: alone on its line)
        let alone = source[..start].rsplit('\n').next().is_some_and(|before| before.trim().is_empty());
        if !alone || directive < close || !word(directive, directive_to).starts_with("if") {
            continue;
        }
        let moved = [&source[directive..directive_to], &source[close..directive], &source[start..close]].concat();
        let mut others = Vec::new();
        let mut level = 0;
        // (each branch holds declarations: not `#if A __attribute__((x)) #endif` before the rest of one)
        let mut whole = true;
        for t in m + 2..tokens.len() {
            if tokens[t].2 != b'#' {
                continue;
            }
            let directive = word(directive_start(b, tokens[t].0), tokens[t].0);
            if level == 0 && matches!(directive.as_str(), "else" | "elif" | "elifdef" | "elifndef" | "endif") {
                whole &= matches!(tokens[t - 1].2, b'}' | b';' | b'#');
            }
            match directive.as_str() {
                "if" | "ifdef" | "ifndef" => level += 1,
                "endif" if level == 0 => break,
                "endif" => level -= 1,
                "else" | "elif" | "elifdef" | "elifndef" if level == 0 => {
                    if let Some(next) = tokens.get(t + 1).filter(|n| n.2 != b'#') {
                        others.push(next.0);
                    }
                }
                _ => {}
            }
        }
        if !whole || tokens[m + 2].2 == b'#' {
            continue;
        }
        let set = moved.bytes().enumerate().map(|(i, c)| (start + i, c)).collect();
        out.push(SharedTemplate { edit: Edit { blank: Vec::new(), set }, header: (start, close), others });
    }
    out
}

/// `NAME(…)` in a function, with a statement right after it and no `;`: `while (…)`.
fn loop_macros(source: &str) -> Vec<Edit> {
    let b = source.as_bytes();
    let tokens = significant_tokens(b);
    let bodies = in_bodies(source, &tokens);
    let mut out = Vec::new();
    for k in 1..tokens.len().saturating_sub(2) {
        let (start, end, kind) = tokens[k];
        if kind != b'a' || !bodies[k] || end - start < 5 || !macro_convention(&source[start..end]) || tokens[k + 1].2 != b'(' || !matches!(tokens[k - 1].2, b';' | b'{' | b'}') {
            continue;
        }
        let Some(close) = balanced(b, tokens[k + 1].0, b'(', b')') else { continue };
        let Some(next) = tokens[k + 2..].iter().find(|t| t.0 >= close) else { continue };
        if next.2 == b'{' || next.2 == b'a' && !matches!(&source[next.0..next.1], "else" | "case" | "default") {
            let set = b"while".iter().enumerate().map(|(i, c)| (start + i, *c)).collect();
            out.push(Edit { blank: vec![(start + 5, end)], set });
        }
    }
    out
}

/// `LIB_TRY {` in a function, and `} LIB_CATCH(x)` before the `}` that ends it: blanked, the block stays.
fn block_macros(source: &str) -> Vec<Edit> {
    let b = source.as_bytes();
    let tokens = significant_tokens(b);
    let bodies = in_bodies(source, &tokens);
    let mut out = Vec::new();
    for k in 1..tokens.len().saturating_sub(1) {
        let (start, end, kind) = tokens[k];
        if kind != b'a' || !bodies[k] || !macro_convention(&source[start..end]) || !matches!(tokens[k - 1].2, b';' | b'{' | b'}') {
            continue;
        }
        if tokens[k + 1].2 == b'{' {
            out.push(Edit { blank: vec![(start, end)], set: Vec::new() });
        } else if tokens[k + 1].2 == b'(' && tokens[k - 1].2 == b'}' {
            let Some(close) = balanced(b, tokens[k + 1].0, b'(', b')') else { continue };
            if tokens[k + 2..].iter().find(|t| t.0 >= close).is_some_and(|t| t.2 == b'}') {
                out.push(Edit { blank: vec![(start, close)], set: Vec::new() });
            }
        }
    }
    out
}

/// `#if GCC` + `LIB_INLINE` + `#endif` before a declaration, or with nothing between them (its macro is already gone): blanked, offsets
/// unchanged. The macro is no name of a type.
pub fn blank_macro_groups(source: &str) -> Option<String> {
    let b = source.as_bytes();
    let tokens = significant_tokens(b);
    let mut out: Option<Vec<u8>> = None;
    for k in 0..tokens.len().saturating_sub(1) {
        if tokens[k].2 != b'#' {
            continue;
        }
        let name = |t: &(usize, usize, u8)| t.2 == b'a' && macro_convention(&source[t.0..t.1]) && !["NAMESPACE", "BEGIN", "END", "EXTERN"].iter().any(|w| source[t.0..t.1].contains(w));
        let held = tokens.get(k + 1..k + 4).filter(|t| name(&t[0]) && t[1].2 == b'#' && t[2].2 == b'a' && (k == 0 || matches!(tokens[k - 1].2, b';' | b'{' | b'}' | b':'))).map(|t| (t[0].0, t[0].1));
        let last = if held.is_some() { tokens[k + 2] } else { tokens[k + 1] };
        if last.2 != b'#' {
            continue;
        }
        let (from, to) = (directive_start(b, tokens[k].0), directive_start(b, last.0));
        let word = |at: usize, end: usize| source[at..end].trim_start().trim_start_matches('#').trim_start().chars().take_while(char::is_ascii_alphabetic).collect::<String>();
        if word(from, tokens[k].0).starts_with("if") && word(to, last.0) == "endif" {
            let bytes = out.get_or_insert_with(|| b.to_vec());
            for (from, to) in [Some((from, tokens[k].0)), held, Some((to, last.0))].into_iter().flatten() {
                bytes[from..to].iter_mut().filter(|c| !matches!(**c, b'\n' | b'\r')).for_each(|c| *c = b' ');
            }
        }
    }
    out.and_then(|bytes| String::from_utf8(bytes).ok())
}

/// A group of the file whose branches hold only storage words, before the rest of a declaration: the first branch stays.
fn conditional_storage(source: &str) -> Vec<Edit> {
    let b = source.as_bytes();
    let tokens = significant_tokens(b);
    let mut out = Vec::new();
    let mut k = 0;
    while k < tokens.len() {
        let mut m = k + 1;
        while m < tokens.len() && tokens[m].2 == b'a' && matches!(&source[tokens[m].0..tokens[m].1], "static" | "extern" | "inline" | "const" | "__inline__" | "__inline") {
            m += 1;
        }
        if tokens[k].2 == b'#' && m > k + 1 && m < tokens.len() && tokens[m].2 == b'#' {
            let (from, to) = (directive_start(b, tokens[k].0), directive_start(b, tokens[m].0));
            let word = |at: usize, end: usize| source[at..end].trim_start().trim_start_matches('#').trim_start().chars().take_while(char::is_ascii_alphabetic).collect::<String>();
            if word(from, tokens[k].0).starts_with("if") && word(to, tokens[m].0) == "endif" {
                out.push(Edit { blank: vec![(from, tokens[k].0), (to, tokens[m].0)], set: Vec::new() });
            }
        }
        k = m.max(k + 1);
    }
    out
}

/// The group whose branches are alternative headers of the function whose body follows it: the first header stays.
fn conditional_headers(source: &str) -> Vec<Edit> {
    let b = source.as_bytes();
    let tokens = significant_tokens(b);
    let mut out = Vec::new();
    for k in 1..tokens.len().saturating_sub(1) {
        if tokens[k].2 != b'#' || tokens[k + 1].2 != b'{' || tokens[k - 1].2 != b')' {
            continue;
        }
        // back to the directive that opens the group, on its own level and with nothing but headers inside
        let mut directives = vec![(directive_start(b, tokens[k].0), tokens[k].0)];
        for t in tokens[..k].iter().rev() {
            if matches!(t.2, b';' | b'}' | b'{') {
                break;
            }
            if t.2 != b'#' {
                continue;
            }
            let from = directive_start(b, t.0);
            directives.push((from, t.0));
            let word: String = source[from..t.0].trim_start().trim_start_matches('#').trim_start().chars().take_while(char::is_ascii_alphabetic).collect();
            match word.as_str() {
                "else" | "elif" => {}
                "if" | "ifdef" | "ifndef" if directives.len() > 2 => {
                    let second = directives[directives.len() - 2].0;
                    out.push(Edit { blank: vec![(from, t.0), (second, tokens[k].0)], set: Vec::new() });
                    break;
                }
                _ => break,
            }
        }
    }
    out
}

/// The directives among the elements of `= { … }`.
fn conditional_elements(source: &str) -> Vec<Edit> {
    let b = source.as_bytes();
    let mut braces: Vec<bool> = Vec::new();
    let mut previous = b';';
    let mut blank = Vec::new();
    for (at, _, kind) in significant_tokens(b) {
        match kind {
            b'{' => braces.push(previous == b'=' || braces.last() == Some(&true)),
            b'}' => {
                braces.pop();
            }
            b'#' if braces.last() == Some(&true) => {
                let start = directive_start(b, at);
                let word: String = source[start..at].trim_start().trim_start_matches('#').trim_start().chars().take_while(char::is_ascii_alphabetic).collect();
                if matches!(word.as_str(), "if" | "ifdef" | "ifndef" | "else" | "elif" | "endif") {
                    blank.push((start, at));
                }
                continue;
            }
            _ => {}
        }
        previous = kind;
    }
    if blank.is_empty() { Vec::new() } else { vec![Edit { blank, set: Vec::new() }] }
}

/// `typename` before a qualified name that is called or brace-initialized, where an expression is expected.
fn typename_expressions(source: &str) -> Vec<Edit> {
    let b = source.as_bytes();
    let tokens = significant_tokens(b);
    let mut out = Vec::new();
    for k in 1..tokens.len() {
        let (start, end, kind) = tokens[k];
        if kind != b'a' || &source[start..end] != "typename" {
            continue;
        }
        let previous = tokens[k - 1];
        let expression = matches!(previous.2, b'(' | b',' | b'=' | b'{' | b'?' | b'!') || previous.2 == b'a' && &source[previous.0..previous.1] == "return";
        if !expression {
            continue;
        }
        // the name with its template arguments
        let (mut angle, mut qualified) = (0i32, false);
        for t in &tokens[k + 1..] {
            match t.2 {
                b'<' => angle += 1,
                b'>' => angle -= 1,
                _ if angle > 0 => {}
                b':' => qualified = true,
                b'a' => {}
                b'{' | b'(' if qualified => {
                    out.push(Edit { blank: vec![(start, end)], set: Vec::new() });
                    break;
                }
                _ => break,
            }
            if angle < 0 {
                break;
            }
        }
    }
    out
}

/// The `#if` groups inside function bodies that touch an error, innermost first (the groups of a file or namespace hold
/// declarations, whose branches the engine reads as such): their directives and every branch but the first blanked.
fn broken_conditionals(source: &str, errors: &[(usize, usize)]) -> Vec<Edit> {
    struct Group {
        start: usize,
        /// the directive that ends the first branch
        first: Option<usize>,
        /// `#ifdef _WIN32 … #else …`: the second branch is the one read
        windows: bool,
        directives: Vec<(usize, usize)>,
    }
    let b = source.as_bytes();
    let mut open: Vec<Group> = Vec::new();
    let mut out: Vec<(usize, usize, Edit)> = Vec::new();
    // the open braces: whether each is (in) the body of a function
    let mut braces: Vec<bool> = Vec::new();
    // (the parentheses open outside every body: a list of parameters)
    let mut list = 0i32;
    // in the head of a class (`class C #if A : public B #endif {`): 1 after `class`, 2 after its `:`
    let mut head = 0u8;
    let mut previous = (0usize, 0usize, b';');
    let mut branches: Branches<Vec<bool>> = Branches(Vec::new());
    for token in significant_tokens(b) {
        let (at, _, kind) = token;
        if kind == b'#' {
            branches.directive(source, at, &mut braces);
        }
        let before = std::mem::replace(&mut previous, token);
        head = match (kind, head) {
            (b'a', _) if matches!(&source[token.0..token.1], "class" | "struct") && head < 2 => 1,
            (b':', 1) => 2,
            (b'{' | b';', _) | (b'>' | b',' | b'(' | b')' | b'=', 1) => 0,
            _ => head,
        };
        match kind {
            b'{' => {
                let body = before.2 == b')' || before.2 == b'a' && matches!(&source[before.0..before.1], "const" | "noexcept" | "override" | "final");
                braces.push(body || braces.last() == Some(&true));
                list = 0;
            }
            b'}' => {
                braces.pop();
            }
            b'(' if braces.last() != Some(&true) => list += 1,
            b')' => list = (list - 1).max(0),
            b';' => list = 0,
            _ => {}
        }
        if kind != b'#' || braces.last() != Some(&true) && list == 0 && head == 0 {
            continue;
        }
        // (the token of a directive stands at its end)
        let start = directive_start(b, at);
        let word: String = source[start..at].trim_start().trim_start_matches('#').trim_start().chars().take_while(char::is_ascii_alphabetic).collect();
        match word.as_str() {
            "if" | "ifdef" | "ifndef" => {
                let condition: String = source[start..at].trim_start().trim_start_matches('#').trim().chars().filter(|c| !matches!(c, ' ' | '(' | ')')).collect();
                let windows = matches!(condition.trim_start_matches("ifdef").trim_start_matches("if").trim_start_matches("defined"), "_WIN32" | "WIN32" | "_WIN64" | "_MSC_VER" | "__MINGW32__");
                open.push(Group { start, first: None, windows, directives: vec![(start, at)] });
            }
            "else" | "elif" | "elifdef" | "elifndef" => {
                if let Some(g) = open.last_mut() {
                    g.first.get_or_insert(start);
                    g.directives.push((start, at));
                }
            }
            "endif" => {
                let Some(mut g) = open.pop() else { continue };
                g.directives.push((start, at));
                let mut blank = g.directives.clone();
                match g.first {
                    // (`#ifdef _WIN32 … #else …`, as the program is built elsewhere)
                    Some(first) if g.windows && g.directives.len() == 3 => blank.push((g.start, g.directives[1].1.max(first))),
                    Some(first) => blank.push((first, at)),
                    None => {}
                }
                out.push((g.start, at, Edit { blank, set: Vec::new() }));
            }
            _ => {}
        }
    }
    out.retain(|(start, end, _)| errors.iter().any(|(from, to)| *start <= *to + 200 && *from <= *end + 200));
    out.sort_by_key(|(start, end, _)| end - start);
    out.into_iter().map(|(_, _, e)| e).collect()
}

fn directive_start(b: &[u8], end: usize) -> usize {
    // the last line start from which the directive ends at `end`
    let mut from = end;
    while from > 0 {
        let line = b[..from].iter().rposition(|c| *c == b'\n').map_or(0, |p| p + 1);
        let first = b[line..].iter().position(|c| !c.is_ascii_whitespace()).map_or(line, |p| line + p);
        if b.get(first) == Some(&b'#') && directive_end(b, first) == end {
            return line;
        }
        if line == 0 {
            break;
        }
        from = line - 1;
    }
    end
}

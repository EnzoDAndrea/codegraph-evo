// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the functions the macros of a repository
//! write where they are used at file, namespace or class scope. The parser records the uses of a file ([`macro_uses`]) and the text of
//! its macros; the server, which sees the macros of the included files, expands a use ([`expand`]) and has the text read as a source
//! of its own, in the scope of the use ([`Written`]).
use super::{is_ident, is_keyword, Scanner, Token};
use serde::{Deserialize, Serialize};

/// The text of a macro that is kept, and the longest text a use may become.
const BODY: usize = 8192;
const LIMIT: usize = 65_536;
const DEPTH: usize = 24;

/// The replacement list kept for the server: comments out, spaces joined; None for one that is too long or a plain value.
pub(super) fn body(replacement: &[u8], function_like: bool) -> Option<String> {
    let text = without_comments(&String::from_utf8_lossy(replacement));
    let value = text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '"' | '\'' | '-'));
    (text.len() <= if function_like { BODY } else { BODY / 4 } && !(value && !function_like)).then_some(text)
}

fn without_comments(text: &str) -> String {
    let (b, mut out, mut i) = (text.as_bytes(), Vec::new(), 0usize);
    let mut quote = 0u8;
    while i < b.len() {
        if quote != 0 {
            out.push(b[i]);
            if b[i] == b'\\' && i + 1 < b.len() {
                i += 1;
                out.push(b[i]);
            } else if b[i] == quote {
                quote = 0;
            }
        } else if b[i..].starts_with(b"/*") {
            i = b[i + 2..].windows(2).position(|w| w == b"*/").map_or(b.len(), |p| i + 2 + p + 1);
            out.push(b' ');
        } else if b[i..].starts_with(b"//") {
            break;
        } else if b[i].is_ascii_whitespace() {
            if out.last().is_some_and(|l| *l != b' ') {
                out.push(b' ');
            }
        } else {
            // (`1'000` is a number)
            if matches!(b[i], b'"' | b'\'') && !(b[i] == b'\'' && out.last().is_some_and(u8::is_ascii_digit)) {
                quote = b[i];
            }
            out.push(b[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).trim().to_owned()
}

/// A scope around a use: a namespace (`head` empty) or a class with its head as written (`template <typename T> struct Box`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Around {
    #[serde(rename = "n")]
    pub name: String,
    #[serde(rename = "h", default, skip_serializing_if = "String::is_empty")]
    pub head: String,
}

/// A use of what may be a macro, a statement of its own at file, namespace or class scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroUse {
    #[serde(rename = "n")]
    pub name: String,
    /// the arguments as written, without the parentheses; None for a name alone
    #[serde(rename = "a", default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    #[serde(rename = "s")]
    pub start: usize,
    #[serde(rename = "e")]
    pub end: usize,
    #[serde(rename = "l")]
    pub line: usize,
    #[serde(rename = "m")]
    pub last_line: usize,
    /// the bytes of the body that follows (`HANDLER(open) { … }`)
    #[serde(rename = "b", default, skip_serializing_if = "Option::is_none")]
    pub body: Option<(usize, usize)>,
    #[serde(rename = "v", default, skip_serializing_if = "String::is_empty")]
    pub access: String,
    #[serde(rename = "w", default, skip_serializing_if = "Vec::is_empty")]
    pub around: Vec<Around>,
    /// a statement of a function body: the last line of its block
    #[serde(rename = "k", default, skip_serializing_if = "Option::is_none")]
    pub block: Option<usize>,
    /// the byte where the class around it starts (its keyword)
    #[serde(rename = "c", default, skip_serializing_if = "Option::is_none")]
    pub class: Option<usize>,
}

/// What an open brace holds.
#[derive(Clone)]
enum Open {
    Namespace(Vec<String>),
    Class { head: String, name: String, start: usize, access: &'static str },
    Other,
}

/// The macros of test frameworks: their body is read as a function by other rules.
const TESTS: [&[u8]; 12] = [b"TEST", b"TEST_F", b"TEST_P", b"TYPED_TEST", b"TYPED_TEST_P", b"TEST_CASE", b"SCENARIO", b"TEST_CASE_METHOD", b"TEST_CASE_FIXTURE",
    b"SCENARIO_METHOD", b"GTEST_TEST", b"SECTION"];

/// Every use of the source, in order.
pub(crate) fn macro_uses(source: &str) -> Vec<MacroUse> {
    let bytes = source.as_bytes();
    let mut scanner = Scanner { s: bytes, i: 0 };
    let mut stack: Vec<Open> = Vec::new();
    // the tokens of the current statement, with their start
    let mut statement: Vec<(usize, Token)> = Vec::new();
    let mut out: Vec<MacroUse> = Vec::new();
    let mut counted = (0usize, 1usize);
    let mut line_of = |at: usize| {
        let (from, line) = counted;
        if at >= from {
            counted = (at, line + bytes[from..at].iter().filter(|b| **b == b'\n').count());
        }
        counted.1
    };
    // `#if 0`: nothing in it is there; the braces follow the first branch of a group
    let mut groups: Vec<(Vec<Open>, Option<Vec<Open>>, bool)> = Vec::new();
    // the statements of bodies whose block is still open: the depth of the block, their place in the list
    let mut inner: Vec<(usize, usize)> = Vec::new();
    while let Some((at, token)) = scanner.next() {
        let at_scope = stack.iter().all(|o| !matches!(o, Open::Other));
        match token {
            Token::Directive => {
                let text = String::from_utf8_lossy(&bytes[at + 1..scanner.i]).trim().to_owned();
                if text.starts_with("if") {
                    let none = text.strip_prefix("if").is_some_and(|c| matches!(c.trim(), "0" | "false")) || groups.last().is_some_and(|g| g.2);
                    groups.push((stack.clone(), None, none));
                } else if text.starts_with("el") {
                    if let Some(group) = groups.last_mut() {
                        // (a brace opened in one branch and again in the other is open once)
                        let ended = std::mem::replace(&mut stack, group.0.clone());
                        group.1.get_or_insert(ended);
                        group.2 = false;
                    }
                    statement.clear();
                } else if text.starts_with("endif") {
                    if let Some((_, Some(first), _)) = groups.pop() {
                        stack = first;
                    }
                }
                continue;
            }
            Token::Punct(b'{') => {
                let opened = if at_scope { opens(&statement, bytes, at) } else { Open::Other };
                stack.push(opened);
                statement.clear();
                continue;
            }
            Token::Punct(b'}') => {
                while let Some((_, i)) = inner.last().copied().filter(|(depth, _)| *depth >= stack.len()) {
                    out[i].block = Some(line_of(at));
                    inner.pop();
                }
                stack.pop();
                statement.clear();
                continue;
            }
            Token::Punct(b';') => {
                statement.clear();
                continue;
            }
            Token::Ident(b"public" | b"private" | b"protected" | b"signals" | b"slots" | b"Q_SIGNALS") if at_scope && statement.is_empty() => {
                let word: &'static str = match token { Token::Ident(b"private") => "private", Token::Ident(b"protected") => "protected", _ => "public" };
                let save = scanner.i;
                let mut next = scanner.next();
                if matches!(next, Some((_, Token::Ident(b"slots" | b"Q_SLOTS")))) {
                    next = scanner.next();
                }
                if matches!(next, Some((_, Token::Punct(b':')))) {
                    if let Some(Open::Class { access, .. }) = stack.last_mut() {
                        *access = word;
                    }
                } else {
                    scanner.i = save;
                    statement.push((at, token));
                }
                continue;
            }
            _ => {}
        }
        if groups.last().is_some_and(|g| g.2) {
            continue;
        }
        if !at_scope {
            if let (Token::Ident(name), true) = (&token, statement.is_empty()) {
                if let Some((arguments, last)) = local(bytes, name, scanner.i) {
                    let line = line_of(at);
                    inner.push((stack.len(), out.len()));
                    out.push(MacroUse { name: String::from_utf8_lossy(name).into_owned(), arguments, start: at, end: last, line, last_line: line, body: None, access: String::new(), around: Vec::new(), block: Some(line), class: None });
                    scanner.i = last;
                    continue;
                }
            }
            statement.push((at, token));
            continue;
        }
        if let (Token::Ident(name), true) = (&token, statement.is_empty()) {
            let own = matches!(stack.last(), Some(Open::Class { name: class, .. }) if class.split('<').next().unwrap_or("").rsplit("::").next().unwrap_or("").as_bytes() == *name);
            if !own && !is_keyword(name) && !TESTS.contains(name) && !name.first().is_some_and(u8::is_ascii_digit) {
                let end = scanner.i;
                if let Some((arguments, last, body)) = invocation(bytes, end) {
                    let (line, last_line) = (line_of(at), line_of(last.max(at)));
                    let class = match stack.last() { Some(Open::Class { start, .. }) => Some(*start), _ => None };
                    let access = match stack.last() { Some(Open::Class { access, .. }) => (*access).to_owned(), _ => String::new() };
                    let around = stack.iter().flat_map(|o| match o {
                        Open::Namespace(names) => names.iter().map(|n| Around { name: n.clone(), head: String::new() }).collect(),
                        Open::Class { head, name, .. } => vec![Around { name: name.clone(), head: head.clone() }],
                        Open::Other => Vec::new(),
                    }).collect();
                    let body = body.and_then(|open| closing(bytes, open).map(|close| (open, close)));
                    let with_body = body.is_some();
                    out.push(MacroUse { name: String::from_utf8_lossy(name).into_owned(), arguments, start: at, end: last, line, last_line, body, access, around, block: None, class });
                    scanner.i = last;
                    // (the body is read as any other: its brace opens a scope of its own)
                    if with_body {
                        statement.push((at, Token::Literal));
                    }
                    continue;
                }
            }
        }
        statement.push((at, token));
    }
    out
}

/// `LIB_D(Widget);`, `LIB_D();`, a statement in capitals with nothing but names given to it, that may declare
/// variables; not the checks and the logs, which are many and declare none.
fn local(bytes: &[u8], name: &[u8], end: usize) -> Option<(Option<String>, usize)> {
    const NONE: [&[u8]; 14] = [b"EXPECT", b"ASSERT", b"CHECK", b"REQUIRE", b"LOG", b"Q_UNUSED", b"Q_EMIT", b"SPDLOG", b"DCHECK", b"VLOG", b"TRACE", b"SECTION", b"GTEST", b"UNUSED"];
    if name.len() < 2 || !all_upper(bytes, end) || NONE.iter().any(|n| name.starts_with(n)) {
        return None;
    }
    let mut look = Scanner { s: bytes, i: end };
    let (at, next) = look.next()?;
    match next {
        Token::Punct(b';') => Some((None, end)),
        Token::Punct(b'(') => {
            let close = balanced(bytes, at)?;
            let given = String::from_utf8_lossy(&bytes[at + 1..close - 1]).trim().to_owned();
            let plain = given.len() <= 120 && given.chars().all(|c| c.is_ascii_alphanumeric() || " _:,<>*&".contains(c));
            (plain && matches!(Scanner { s: bytes, i: close }.next(), Some((_, Token::Punct(b';'))))).then_some((Some(given), close))
        }
        _ => None,
    }
}

/// After a name at `i`: its arguments, the end of the use, the brace of a body. None when a declaration may go on after it.
fn invocation(bytes: &[u8], i: usize) -> Option<(Option<String>, usize, Option<usize>)> {
    let mut look = Scanner { s: bytes, i };
    let first = look.next();
    let (arguments, end, next) = if let Some((open, Token::Punct(b'('))) = first {
        let close = balanced(bytes, open)?;
        look.i = close;
        (Some(String::from_utf8_lossy(&bytes[open + 1..close - 1]).trim().to_owned()), close, look.next())
    } else {
        (None, i, first)
    };
    let new_line = |at: usize| bytes[end..at].contains(&b'\n');
    match next {
        None => Some((arguments, end, None)),
        Some((at, Token::Punct(b'{'))) => arguments.is_some().then_some((arguments, end, Some(at))),
        Some((_, Token::Punct(b';'))) => arguments.is_some().then_some((arguments, end, None)),
        Some((_, Token::Punct(b'}'))) => Some((arguments, end, None)),
        Some((at, Token::Directive)) if new_line(at) => Some((arguments, end, None)),
        // (the name alone is the type or the macro of the declaration that follows, unless a label or a line of its own says otherwise)
        Some((at, Token::Ident(word))) => {
            if matches!(word, b"const" | b"noexcept" | b"override" | b"final" | b"volatile" | b"requires" | b"try") {
                return None;
            }
            let label = matches!(word, b"public" | b"private" | b"protected");
            (arguments.is_some() && (new_line(at) || look_like_use(bytes, at)) || arguments.is_none() && new_line(at) && (label || all_upper(bytes, i))).then_some((arguments, end, None))
        }
        Some((at, Token::Punct(b'~' | b'['))) if new_line(at) => Some((arguments, end, None)),
        _ => None,
    }
}

fn all_upper(bytes: &[u8], end: usize) -> bool {
    let word = bytes[..end].iter().rev().take_while(|b| is_ident(**b));
    let mut any = false;
    for b in word {
        if b.is_ascii_lowercase() {
            return false;
        }
        any |= b.is_ascii_uppercase();
    }
    any
}

/// `NAME(` at `at`, in capitals: one more use on the line.
fn look_like_use(bytes: &[u8], at: usize) -> bool {
    let end = at + bytes[at..].iter().position(|b| !is_ident(*b)).unwrap_or(bytes.len() - at);
    all_upper(bytes, end) && bytes.get(end) == Some(&b'(')
}

/// The end of the group that opens at `open` with `(`; None with a brace out of balance or a directive in it (a `;` is one more thing a
/// macro may be given: `CONFIGURATION(Name, Option<int> size{3};)`).
fn balanced(bytes: &[u8], open: usize) -> Option<usize> {
    let mut scanner = Scanner { s: bytes, i: open };
    let mut stack = Vec::new();
    while let Some((at, token)) = scanner.next() {
        match token {
            Token::Punct(c @ (b'(' | b'{' | b'[')) => stack.push(c),
            Token::Punct(c @ (b')' | b'}' | b']')) => {
                let expected = match c { b')' => b'(', b'}' => b'{', _ => b'[' };
                if stack.pop() != Some(expected) {
                    return None;
                }
                if stack.is_empty() {
                    return Some(at + 1);
                }
            }
            Token::Directive => return None,
            _ => {}
        }
        if at > open + LIMIT {
            return None;
        }
    }
    None
}

/// The end of the body that opens at `open`, the braces of the first branch of each group counted.
fn closing(bytes: &[u8], open: usize) -> Option<usize> {
    let mut scanner = Scanner { s: bytes, i: open };
    let mut depth = 0usize;
    let mut groups: Vec<usize> = Vec::new();
    while let Some((at, token)) = scanner.next() {
        match token {
            Token::Punct(b'{') => depth += 1,
            Token::Punct(b'}') => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            Token::Directive => {
                let text = String::from_utf8_lossy(&bytes[at + 1..scanner.i]).trim().to_owned();
                if text.starts_with("if") {
                    groups.push(depth);
                } else if text.starts_with("el") {
                    depth = *groups.last()?;
                } else if text.starts_with("endif") {
                    groups.pop();
                }
            }
            _ => {}
        }
    }
    None
}

/// What the brace at `at` opens after `statement`.
fn opens(statement: &[(usize, Token)], bytes: &[u8], at: usize) -> Open {
    let words: Vec<&Token> = statement.iter().map(|(_, t)| t).collect();
    if let [Token::Ident(b"extern"), Token::Literal] = words[..] {
        return Open::Namespace(Vec::new());
    }
    let from = usize::from(matches!(words.first(), Some(Token::Ident(b"inline" | b"export"))));
    if matches!(words.get(from), Some(Token::Ident(b"namespace"))) {
        let names = words[from + 1..].iter().filter_map(|t| match t { Token::Ident(w) if *w != b"inline" => Some(String::from_utf8_lossy(w).into_owned()), _ => None }).collect::<Vec<_>>();
        // (`namespace [[deprecated]] n`, `namespace N __attribute__((x))`: not read)
        if words[from + 1..].iter().all(|t| matches!(t, Token::Ident(_) | Token::Punct(b':'))) {
            return if names.is_empty() { Open::Namespace(vec![String::new()]) } else { Open::Namespace(names) };
        }
        return Open::Other;
    }
    // the class keyword outside template parameters and parentheses
    let (mut angle, mut paren) = (0i32, 0i32);
    let mut keyword = None;
    for (i, (_, t)) in statement.iter().enumerate() {
        match t {
            Token::Ident(b"template") => {}
            Token::Punct(b'<') if paren == 0 => angle += 1,
            Token::Punct(b'>') if paren == 0 && angle > 0 => angle -= 1,
            Token::Punct(b'(') => paren += 1,
            Token::Punct(b')') => paren -= 1,
            Token::Ident(b"class" | b"struct" | b"union") if angle == 0 && paren == 0 => {
                keyword = Some(i);
                break;
            }
            Token::Ident(b"enum") | Token::Punct(b'=') if angle == 0 && paren == 0 => return Open::Other,
            _ => {}
        }
    }
    let Some(keyword) = keyword else { return Open::Other };
    // the name: the last path before `final`, the bases or the brace; `struct Item* make() {` is a function
    let (mut end, mut i) = (at, keyword + 1);
    let (mut angle, mut name_start, mut previous_colon) = (0i32, None, false);
    while i < statement.len() {
        let (start, t) = &statement[i];
        match t {
            Token::Ident(b"final") if angle == 0 && name_start.is_some() => { end = *start; break; }
            Token::Ident(b"alignas" | b"__attribute__" | b"__declspec") if angle == 0 => {
                let open = statement.get(i + 1).map(|(s, _)| *s).unwrap_or(at);
                let Some(close) = balanced(bytes, open) else { return Open::Other };
                while statement.get(i + 1).is_some_and(|(s, _)| *s < close) { i += 1; }
            }
            Token::Punct(b'(') if angle == 0 => {
                // `class API(1) Name`
                let Some(close) = balanced(bytes, *start) else { return Open::Other };
                while statement.get(i + 1).is_some_and(|(s, _)| *s < close) { i += 1; }
                if !matches!(statement.get(i + 1), Some((_, Token::Ident(_)))) {
                    return Open::Other;
                }
                name_start = None;
            }
            Token::Ident(_) if angle == 0 => {
                if !previous_colon {
                    name_start = Some(*start);
                }
                previous_colon = false;
            }
            Token::Punct(b'<') => angle += 1,
            Token::Punct(b'>') => angle -= 1,
            Token::Punct(b':') if angle == 0 => {
                if matches!(statement.get(i + 1), Some((s, Token::Punct(b':'))) if *s == start + 1) {
                    i += 1;
                    previous_colon = true;
                } else {
                    end = *start;
                    break;
                }
            }
            Token::Punct(b'[' | b']') => {}
            Token::Punct(b'*' | b'&' | b'=') if angle == 0 => return Open::Other,
            _ => {}
        }
        i += 1;
    }
    let Some(name_start) = name_start else { return Open::Other };
    let compact = |from: usize, to: usize| String::from_utf8_lossy(&bytes[from..to]).split_whitespace().collect::<Vec<_>>().join(" ");
    // (`template <…> struct`, the macros of the head left out)
    let template = statement.iter().position(|(_, t)| matches!(t, Token::Ident(b"template"))).filter(|t| *t < keyword).map_or(String::new(), |t| compact(statement[t].0, statement[keyword].0));
    let word = match statement[keyword].1 { Token::Ident(w) => String::from_utf8_lossy(w).into_owned(), _ => String::new() };
    let name = compact(name_start, end);
    Open::Class {
        head: format!("{template} {word}").trim().to_owned(),
        access: if word == "class" { "private" } else { "public" },
        name, start: statement[keyword].0,
    }
}

/// A macro as the server knows it at a use.
#[derive(Debug, Clone)]
pub struct Definition {
    /// None for an object-like macro
    pub parameters: Option<Vec<String>>,
    pub body: String,
}

/// What a name stands for at a use.
pub enum Meaning {
    /// no macro of the repository
    Name,
    Macro(Definition),
    /// a macro whose text is not known, or that has several: the use cannot be expanded
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
enum Piece {
    Word(String),
    /// a literal, a punctuation mark
    Text(String),
    Space,
}

/// A piece and the macros that may not be expanded in it again.
type Marked = (Piece, Vec<String>);

fn pieces(text: &str) -> Vec<Piece> {
    let bytes = text.as_bytes();
    let mut scanner = Scanner { s: bytes, i: 0 };
    let mut out = Vec::new();
    let mut last = 0usize;
    loop {
        // (`#` at the start of a line is a directive for the scanner: never in a replacement list, which it follows by a space)
        let from = scanner.i;
        let hash = bytes[from..].iter().position(|b| !b.is_ascii_whitespace()).map(|p| from + p).filter(|p| bytes[*p] == b'#');
        if let Some(at) = hash {
            if at > last {
                out.push(Piece::Space);
            }
            let end = if bytes.get(at + 1) == Some(&b'#') { at + 2 } else { at + 1 };
            out.push(Piece::Text(text[at..end].to_owned()));
            scanner.i = end;
            last = end;
            continue;
        }
        let Some((at, token)) = scanner.next() else { break };
        if at > last {
            out.push(Piece::Space);
        }
        let end = scanner.i;
        let written = String::from_utf8_lossy(&bytes[at..end]).into_owned();
        out.push(if matches!(token, Token::Ident(_)) { Piece::Word(written) } else { Piece::Text(written) });
        last = end;
    }
    out
}

fn text_of(all: &[Marked]) -> String {
    let mut out = String::new();
    for (piece, _) in all {
        match piece {
            Piece::Word(w) | Piece::Text(w) => {
                // (two words that were two tokens stay two)
                if out.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') && w.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
                    out.push(' ');
                }
                out.push_str(w);
            }
            Piece::Space => if !out.ends_with(' ') { out.push(' ') },
        }
    }
    out.trim().to_owned()
}

/// The arguments of the group that opens at `all[open]`, and the index after its `)`.
fn split_arguments(all: &[Marked], open: usize) -> Option<(Vec<Vec<Marked>>, usize)> {
    let (mut depth, mut out, mut i) = (0i32, vec![Vec::new()], open);
    while i < all.len() {
        if let Piece::Text(t) = &all[i].0 {
            match t.as_str() {
                "(" | "{" | "[" => depth += 1,
                ")" | "}" | "]" => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((out.into_iter().map(trimmed).collect(), i + 1));
                    }
                }
                "," if depth == 1 => {
                    out.push(Vec::new());
                    i += 1;
                    continue;
                }
                _ => {}
            }
        }
        if i > open {
            out.last_mut()?.push(all[i].clone());
        }
        i += 1;
    }
    None
}

fn trimmed(mut all: Vec<Marked>) -> Vec<Marked> {
    while all.last().is_some_and(|p| p.0 == Piece::Space) {
        all.pop();
    }
    let lead = all.iter().take_while(|p| p.0 == Piece::Space).count();
    all.drain(..lead);
    all
}

/// The text a use becomes, every macro of the repository in it expanded; None when it cannot be known.
pub fn expand(name: &str, arguments: Option<&str>, meaning: &dyn Fn(&str) -> Meaning) -> Option<String> {
    let mut all: Vec<Marked> = vec![(Piece::Word(name.to_owned()), Vec::new())];
    if let Some(arguments) = arguments {
        all.push((Piece::Text("(".into()), Vec::new()));
        all.extend(pieces(arguments).into_iter().map(|p| (p, Vec::new())));
        all.push((Piece::Text(")".into()), Vec::new()));
    }
    let mut work = 0usize;
    Some(text_of(&scanned(all, meaning, 0, &mut work)?))
}

fn scanned(all: Vec<Marked>, meaning: &dyn Fn(&str) -> Meaning, depth: usize, work: &mut usize) -> Option<Vec<Marked>> {
    if depth > DEPTH {
        return None;
    }
    let mut pending: std::collections::VecDeque<Marked> = all.into();
    let mut out: Vec<Marked> = Vec::new();
    while let Some((piece, hidden)) = pending.pop_front() {
        *work += 1;
        if *work > LIMIT {
            return None;
        }
        let Piece::Word(word) = &piece else { out.push((piece, hidden)); continue };
        if hidden.contains(word) {
            out.push((piece, hidden));
            continue;
        }
        let definition = match meaning(word) {
            Meaning::Name => { out.push((piece, hidden)); continue; }
            Meaning::Unknown => return None,
            Meaning::Macro(definition) => definition,
        };
        let mut hide = hidden.clone();
        hide.push(word.clone());
        let replaced = match &definition.parameters {
            None => pieces(&definition.body).into_iter().map(|p| (p, hide.clone())).collect::<Vec<_>>(),
            Some(parameters) => {
                let open = pending.iter().position(|p| p.0 != Piece::Space).filter(|i| pending[*i].0 == Piece::Text("(".into()));
                // (the name of a function-like macro without arguments stays a name)
                let Some(open) = open else { out.push((piece, hidden)); continue };
                let rest: Vec<Marked> = pending.make_contiguous().to_vec();
                let (mut given, end) = split_arguments(&rest, open)?;
                pending.drain(..end);
                if parameters.is_empty() && given.len() == 1 && given[0].is_empty() {
                    given.clear();
                }
                let variadic = parameters.last().is_some_and(|p| p.ends_with("..."));
                let named = parameters.len() - usize::from(variadic);
                if given.len() < named || !variadic && given.len() != parameters.len() {
                    return None;
                }
                substituted(&definition.body, parameters, given, named, variadic, &hide, meaning, depth, work)?
            }
        };
        for p in replaced.into_iter().rev() {
            pending.push_front(p);
        }
    }
    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn substituted(body: &str, parameters: &[String], given: Vec<Vec<Marked>>, named: usize, variadic: bool, hide: &[String], meaning: &dyn Fn(&str) -> Meaning, depth: usize, work: &mut usize) -> Option<Vec<Marked>> {
    let comma = || (Piece::Text(",".into()), Vec::new());
    let rest: Vec<Marked> = given.iter().skip(named).enumerate().flat_map(|(i, a)| (i > 0).then(comma).into_iter().chain(a.iter().cloned())).collect();
    let rest_name = parameters.last().filter(|_| variadic).map(|p| p.trim_end_matches("...").trim().to_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| "__VA_ARGS__".to_owned());
    let argument = |word: &str| -> Option<Vec<Marked>> {
        if variadic && word == rest_name {
            return Some(rest.clone());
        }
        parameters.iter().take(named).position(|p| p == word).map(|i| given[i].clone())
    };
    let mut body = pieces(body);
    // `__VA_OPT__(x)`: `x` when there is something
    while let Some(at) = body.iter().position(|p| *p == Piece::Word("__VA_OPT__".into())) {
        let marked: Vec<Marked> = body[at + 1..].iter().map(|p| (p.clone(), Vec::new())).collect();
        let open = marked.iter().position(|p| p.0 != Piece::Space)?;
        let (_, end) = split_arguments(&marked, open)?;
        let inner: Vec<Piece> = if rest.is_empty() { Vec::new() } else { body[at + 1 + open + 1..at + end].to_vec() };
        body.splice(at..at + 1 + end, inner);
    }
    let mut out: Vec<Marked> = Vec::new();
    let next_is = |i: usize, what: &str| body[i..].iter().find(|p| **p != Piece::Space).is_some_and(|p| *p == Piece::Text(what.into()));
    let mut i = 0;
    let mut paste = false;
    while i < body.len() {
        let piece = &body[i];
        i += 1;
        if *piece == Piece::Text("##".into()) {
            while out.last().is_some_and(|p| p.0 == Piece::Space) {
                out.pop();
            }
            paste = true;
            continue;
        }
        if paste && *piece == Piece::Space {
            continue;
        }
        // `#x`
        if *piece == Piece::Text("#".into()) {
            let at = body[i..].iter().position(|p| *p != Piece::Space).map(|p| i + p);
            if let Some((at, given)) = at.and_then(|at| match &body[at] { Piece::Word(w) => argument(w).map(|g| (at, g)), _ => None }) {
                let written = text_of(&given).replace('\\', "\\\\").replace('"', "\\\"");
                out.push((Piece::Text(format!("\"{written}\"")), hide.to_vec()));
                i = at + 1;
                paste = false;
                continue;
            }
        }
        let mut added: Vec<Marked> = match piece {
            Piece::Word(w) => match argument(w) {
                // (beside `##` the argument is taken as written)
                Some(given) if paste || next_is(i, "##") => given,
                Some(given) => scanned(given, meaning, depth + 1, work)?,
                None => vec![(piece.clone(), hide.to_vec())],
            },
            _ => vec![(piece.clone(), hide.to_vec())],
        };
        if paste {
            paste = false;
            // `, ## __VA_ARGS__` with nothing there
            if added.is_empty() {
                if out.last().is_some_and(|p| p.0 == Piece::Text(",".into())) {
                    out.pop();
                }
                continue;
            }
            if let Some((left, right)) = out.last().cloned().zip(added.first().cloned()) {
                let glue = |p: &Piece| match p { Piece::Word(w) | Piece::Text(w) => w.clone(), Piece::Space => String::new() };
                if left.0 != Piece::Text(",".into()) {
                    let both = format!("{}{}", glue(&left.0), glue(&right.0));
                    let word = both.bytes().all(is_ident) && !both.is_empty() && !both.as_bytes()[0].is_ascii_digit();
                    out.pop();
                    added[0] = (if word { Piece::Word(both) } else { Piece::Text(both) }, hide.to_vec());
                }
            }
        }
        out.extend(added);
        if out.len() > LIMIT {
            return None;
        }
    }
    Some(out)
}

/// The source that holds only what a use writes, in its scope: read by the parser as a file of its own, its lines are those of the use.
pub struct Written {
    pub source: String,
    /// what is added to a byte of the body that follows the use to have its place in the file
    pub shift: i64,
}

/// `text`, the expansion of `at`; with a body, the head of a function and the body as the file has it.
pub fn written(at: &MacroUse, text: &str, file: Option<&str>) -> Option<Written> {
    let mut head = String::new();
    let mut tail = String::new();
    for scope in &at.around {
        if scope.head.is_empty() {
            head.push_str(&format!("namespace {} {{ ", scope.name));
            tail.insert_str(0, " }");
        } else {
            head.push_str(&format!("{} {} {{ ", scope.head, scope.name));
            tail.insert_str(0, " };");
        }
    }
    if !at.access.is_empty() {
        head.push_str(&format!("{}: ", at.access));
    }
    head.push_str(text);
    let Some((open, close)) = at.body else {
        return Some(Written { source: format!("{}{head}{tail}\n", "\n".repeat(at.line - 1)), shift: 0 });
    };
    let file = file?;
    let body = file.get(open..close)?;
    // (the lines before the body are empty but the last: the columns of the lines after it are those of the file)
    let line = at.line + file.get(at.start..open)?.matches('\n').count();
    let prefix = format!("{}{head} ", "\n".repeat(line - 1));
    let shift = open as i64 - prefix.len() as i64;
    Some(Written { source: format!("{prefix}{body}{tail}\n"), shift })
}

/// Whether a text writes whole declarations: it ends with one, and holds a function, a class or an alias. Its body follows the use when
/// `head` (then it ends with the declarator).
pub fn declares(text: &str, head: bool) -> bool {
    let text = text.trim_end();
    if head {
        return text.contains('(') && !text.ends_with([';', '}', '=', ',']);
    }
    text.ends_with(['}', ';', ':']) && (text.contains('(') || text.contains("struct ") || text.contains("class ") || text.contains("using ") || text.contains("typedef "))
}

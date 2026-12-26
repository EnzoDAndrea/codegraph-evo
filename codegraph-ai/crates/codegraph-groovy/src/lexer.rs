// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Groovy lexer.
//!
//! Follows the Groovy 4 (Parrot) lexical grammar for what the model needs: identifiers,
//! numbers, all string forms (`'…'`, `"…"` GStrings with `${…}` and `$name.path`,
//! triple-quoted, `/…/` slashy where a regex is allowed, `$/…/$` dollar-slashy),
//! comments, operators and significant newlines.

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Ident,
    Num,
    /// A string; GString interpolations are lexed into `parts`.
    Str,
    Op,
    Newline,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: Kind,
    pub text: String,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub column: usize,
    /// Token streams of `${…}` interpolations (Str only); each starts with a `${` token.
    pub parts: Vec<Vec<Token>>,
    /// A GString with any interpolation (`$x` or `${…}`).
    pub interpolated: bool,
}

const OPS: &[&str] = &[
    ">>>=", "<<=", ">>=", "===", "!==", "<=>", "...", "..<", "**=", "?.", "*.", ".&", ".@", "?:", "==~", "=~", "**", "->", "::", "..",
    "==", "!=", "<=", ">=", "&&", "||", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<", "?=",
];

/// Tokens after which a `/` is division, not a slashy string (Parrot `isRegexAllowed`).
fn regex_allowed(prev: Option<&Token>) -> bool {
    match prev {
        None => true,
        Some(t) => match t.kind {
            Kind::Ident => matches!(t.text.as_str(), "return" | "in" | "instanceof" | "case" | "assert" | "throw" | "else" | "new" | "as"),
            Kind::Num | Kind::Str => false,
            Kind::Newline => true,
            Kind::Op => !matches!(t.text.as_str(), ")" | "]" | "}" | "++" | "--"),
        },
    }
}

pub struct Lexer<'a> {
    src: &'a str,
    b: &'a [u8],
    i: usize,
    line_starts: Vec<usize>,
    interpolated: bool,
    /// open brackets; `(` and `[` ignore newlines inside them (as the
    /// Groovy lexer), `{` and interpolations make them significant again.
    brackets: Vec<bool>,
}

pub fn line_starts(src: &str) -> Vec<usize> {
    let mut v = vec![0];
    for (i, c) in src.bytes().enumerate() {
        if c == b'\n' {
            v.push(i + 1);
        }
    }
    v
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a str) -> Self {
        Lexer { src, b: src.as_bytes(), i: 0, line_starts: line_starts(src), interpolated: false, brackets: Vec::new() }
    }

    fn pos(&self, at: usize) -> (usize, usize) {
        let line = self.line_starts.partition_point(|&s| s <= at);
        let col = self.src[self.line_starts[line - 1]..at].chars().count() + 1;
        (line, col)
    }

    fn token(&self, kind: Kind, start: usize, end: usize) -> Token {
        let (line, column) = self.pos(start);
        Token { kind, text: self.src[start..end].to_string(), start, end, line, column, parts: Vec::new(), interpolated: false }
    }

    fn peek(&self, k: usize) -> u8 {
        *self.b.get(self.i + k).unwrap_or(&0)
    }

    pub fn tokens(mut self) -> Vec<Token> {
        let mut out = Vec::new();
        // Shebang line.
        if self.src.starts_with("#!") {
            while self.i < self.b.len() && self.b[self.i] != b'\n' {
                self.i += 1;
            }
        }
        self.run(&mut out, None);
        out
    }

    /// Lexes until end of input, or until the `}` closing an interpolation when `depth` is
    /// Some.
    fn run(&mut self, out: &mut Vec<Token>, mut depth: Option<usize>) {
        while self.i < self.b.len() {
            let c = self.b[self.i];
            let start = self.i;
            match c {
                b'\n' => {
                    self.i += 1;
                    if !self.ignore_newlines() {
                        out.push(self.token(Kind::Newline, start, start + 1));
                    }
                }
                b' ' | b'\t' | b'\r' | 0x0c => self.i += 1,
                b'\\' if self.peek(1) == b'\n' || (self.peek(1) == b'\r' && self.peek(2) == b'\n') => {
                    // line continuation
                    self.i += if self.peek(1) == b'\n' { 2 } else { 3 };
                }
                b'/' if self.peek(1) == b'/' => {
                    // Groovy: a line comment is a newline token (hidden inside parentheses)
                    while self.i < self.b.len() && self.b[self.i] != b'\n' {
                        self.i += 1;
                    }
                    if !self.ignore_newlines() {
                        out.push(self.token(Kind::Newline, start, start));
                    }
                }
                b'/' if self.peek(1) == b'*' => {
                    // Groovy `ignoreMultiLineCommentConditionally`: a newline token only outside
                    // parentheses and when nothing but white space follows it on its line
                    let end = self.src[self.i + 2..].find("*/").map(|k| self.i + 2 + k + 2).unwrap_or(self.b.len());
                    self.i = end;
                    let rest = self.src[end..].split(['\r', '\n']).next().unwrap_or("");
                    if !self.ignore_newlines() && rest.chars().all(char::is_whitespace) {
                        out.push(self.token(Kind::Newline, start, start));
                    }
                }
                b'\'' | b'"' => {
                    let t = self.string();
                    out.push(t);
                }
                b'/' if regex_allowed(out.last()) => {
                    let t = self.slashy(start);
                    out.push(t);
                }
                b'$' if self.peek(1) == b'/' => {
                    let t = self.dollar_slashy(start);
                    out.push(t);
                }
                b'{' => {
                    self.i += 1;
                    out.push(self.token(Kind::Op, start, start + 1));
                    self.brackets.push(false);
                    if let Some(d) = depth.as_mut() {
                        *d += 1;
                    }
                }
                b'}' => {
                    if let Some(d) = depth.as_mut() {
                        if *d == 0 {
                            self.i += 1;
                            return;
                        }
                        *d -= 1;
                    }
                    self.i += 1;
                    out.push(self.token(Kind::Op, start, start + 1));
                    self.brackets.pop();
                }
                _ if c.is_ascii_alphabetic() || c == b'_' || c == b'$' || c >= 0x80 => {
                    while self.i < self.b.len() {
                        let d = self.b[self.i];
                        if d.is_ascii_alphanumeric() || d == b'_' || d == b'$' || d >= 0x80 {
                            self.i += 1;
                        } else {
                            break;
                        }
                    }
                    out.push(self.token(Kind::Ident, start, self.i));
                }
                // `.5` is a number unless it follows `)` directly
                _ if c.is_ascii_digit()
                    // after a name too (`x.42` is `x(.42)` for the Groovy lexer)
                    || (c == b'.' && self.peek(1).is_ascii_digit() && !matches!(out.last(), Some(t) if t.text == ")" && t.end == start)) =>
                {
                    self.number();
                    out.push(self.token(Kind::Num, start, self.i));
                }
                _ => {
                    let rest = &self.src[self.i..];
                    let op = OPS.iter().find(|o| rest.starts_with(**o)).copied();
                    let len = op.map(str::len).unwrap_or_else(|| rest.chars().next().map(char::len_utf8).unwrap_or(1));
                    self.i += len;
                    let t = self.token(Kind::Op, start, self.i);
                    if t.text.ends_with('(') || t.text.ends_with('[') {
                        // `try (…)` resources are separated by newlines
                        let resources = t.text == "(" && out.last().is_some_and(|p| p.kind == Kind::Ident && p.text == "try");
                        self.brackets.push(!resources);
                    } else if t.text == ")" || t.text == "]" {
                        self.brackets.pop();
                    }
                    out.push(t);
                }
            }
        }
    }

    fn ignore_newlines(&self) -> bool {
        self.brackets.last() == Some(&true)
    }

    fn number(&mut self) {
        let b = self.b;
        if b[self.i] == b'0' && matches!(self.peek(1), b'x' | b'X' | b'b' | b'B') {
            self.i += 2;
            while self.i < b.len() && (b[self.i].is_ascii_hexdigit() || b[self.i] == b'_') {
                self.i += 1;
            }
        } else {
            while self.i < b.len() && (b[self.i].is_ascii_digit() || b[self.i] == b'_') {
                self.i += 1;
            }
            // Fraction only when a digit follows the dot (`1..2` is a range, `1.abs()` a call).
            if self.i < b.len() && b[self.i] == b'.' && self.peek(1).is_ascii_digit() {
                self.i += 1;
                while self.i < b.len() && (b[self.i].is_ascii_digit() || b[self.i] == b'_') {
                    self.i += 1;
                }
            }
            if self.i < b.len() && matches!(b[self.i], b'e' | b'E') {
                let mut j = self.i + 1;
                if j < b.len() && matches!(b[j], b'+' | b'-') {
                    j += 1;
                }
                if j < b.len() && b[j].is_ascii_digit() {
                    self.i = j;
                    while self.i < b.len() && b[self.i].is_ascii_digit() {
                        self.i += 1;
                    }
                }
            }
        }
        if self.i < b.len() && matches!(b[self.i], b'l' | b'L' | b'i' | b'I' | b'g' | b'G' | b'd' | b'D' | b'f' | b'F') {
            self.i += 1;
        }
    }

    /// `$name.path` or `${expr}` inside a GString at `self.i` (on the `$`).
    fn interpolation(&mut self, parts: &mut Vec<Vec<Token>>) {
        self.interpolated = true;
        if self.peek(1) == b'{' {
            let open = self.token(Kind::Op, self.i, self.i + 2);
            self.i += 2;
            let mut inner = vec![open];
            self.brackets.push(false);
            self.run(&mut inner, Some(0));
            self.brackets.pop();
            parts.push(inner);
        } else {
            // `$a.b.c`: identifiers only, no calls.
            self.i += 1;
            loop {
                while self.i < self.b.len() && (self.b[self.i].is_ascii_alphanumeric() || self.b[self.i] == b'_') {
                    self.i += 1;
                }
                if self.peek(0) == b'.' && (self.peek(1).is_ascii_alphabetic() || self.peek(1) == b'_') {
                    self.i += 1;
                } else {
                    break;
                }
            }
        }
    }

    fn string(&mut self) -> Token {
        let start = self.i;
        let outer = std::mem::replace(&mut self.interpolated, false);
        let q = self.b[self.i];
        let triple = self.peek(1) == q && self.peek(2) == q;
        let gstring = q == b'"';
        let mut parts = Vec::new();
        self.i += if triple { 3 } else { 1 };
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c == b'\\' {
                self.i += 2;
                continue;
            }
            if gstring && c == b'$' && (self.peek(1) == b'{' || self.peek(1).is_ascii_alphabetic() || self.peek(1) == b'_') {
                self.interpolation(&mut parts);
                continue;
            }
            if c == q {
                if triple {
                    if self.peek(1) == q && self.peek(2) == q {
                        self.i += 3;
                        break;
                    }
                } else {
                    self.i += 1;
                    break;
                }
            }
            if c == b'\n' && !triple {
                break; // unterminated
            }
            self.i += 1;
        }
        let mut t = self.token(Kind::Str, start, self.i.min(self.b.len()));
        t.parts = parts;
        t.interpolated = std::mem::replace(&mut self.interpolated, outer);
        t
    }

    fn slashy(&mut self, start: usize) -> Token {
        let outer = std::mem::replace(&mut self.interpolated, false);
        self.i += 1;
        let mut parts = Vec::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c == b'\\' && self.peek(1) == b'/' {
                self.i += 2;
                continue;
            }
            if c == b'$' && (self.peek(1) == b'{' || self.peek(1).is_ascii_alphabetic()) {
                self.interpolation(&mut parts);
                continue;
            }
            self.i += 1;
            if c == b'/' {
                break;
            }
        }
        let mut t = self.token(Kind::Str, start, self.i);
        t.parts = parts;
        t.interpolated = std::mem::replace(&mut self.interpolated, outer);
        t
    }

    fn dollar_slashy(&mut self, start: usize) -> Token {
        let outer = std::mem::replace(&mut self.interpolated, false);
        self.i += 2;
        let mut parts = Vec::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c == b'$' && (self.peek(1) == b'$' || self.peek(1) == b'/') {
                self.i += 2;
                continue;
            }
            if c == b'/' && self.peek(1) == b'$' {
                self.i += 2;
                break;
            }
            if c == b'$' && (self.peek(1) == b'{' || self.peek(1).is_ascii_alphabetic()) {
                self.interpolation(&mut parts);
                continue;
            }
            self.i += 1;
        }
        let mut t = self.token(Kind::Str, start, self.i);
        t.parts = parts;
        t.interpolated = std::mem::replace(&mut self.interpolated, outer);
        t
    }
}

pub fn tokenize(src: &str) -> Vec<Token> {
    Lexer::new(src).tokens()
}

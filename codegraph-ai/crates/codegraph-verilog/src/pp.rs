// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the IEEE 1800-2017 §22
//! preprocessor, with the lexer it scans with. Macros the file does not define (command-line
//! defines, macros of included files: A-VLOG-2) decide alternative configurations;
//! `projections` preprocesses the file once per configuration until every reachable branch
//! of every conditional group was active in one of them. `` `include `` is not expanded.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ident,
    /// `$name`
    System,
    Num,
    Str,
    Op,
    /// A use of a macro the configuration defines outside the file: its text is unknown.
    Opaque,
}

#[derive(Debug, Clone)]
pub struct Tok {
    pub kind: Kind,
    pub text: String,
    pub line: usize,
    pub col: usize,
    /// Byte span in the file (of the macro use for expanded tokens).
    pub start: usize,
    pub end: usize,
    /// Produced by a macro expansion.
    pub expanded: bool,
}

#[derive(Debug, Clone)]
pub struct Include {
    pub name: String,
    pub line: usize,
    pub col: usize,
    /// Index of the next output token: the scope the inclusion is in.
    pub at: usize,
}

#[derive(Debug, Clone)]
struct Macro {
    params: Option<Vec<(String, Option<String>)>>,
    body: String,
}

/// Macro state the file decides; absent names are external.
#[derive(Debug, Clone)]
enum Def {
    Defined(Macro),
    Undefined,
}

#[derive(Debug, Default, Clone)]
pub struct Run {
    pub tokens: Vec<Tok>,
    /// Offsets of the directives opening the branches that were active.
    pub active: BTreeSet<usize>,
    /// Offsets of every branch directive seen (active or not).
    pub branches: BTreeSet<usize>,
    /// External macro names whose value decided a condition.
    pub consulted: BTreeSet<String>,
    pub includes: Vec<Include>,
    /// Macros used without a definition in the file.
    pub opaque: BTreeSet<String>,
    pub errors: Vec<String>,
}

/// One preprocessing of the file: the external macros it defines and the result.
#[derive(Debug, Clone)]
pub struct Projection {
    pub defined: BTreeSet<String>,
    pub run: Run,
}

const MAX_RUNS: usize = 256;
const MAX_DEPTH: usize = 64;

/// Projections covering every branch some configuration reaches; the first defines no
/// external macro.
pub fn projections(src: &str) -> Vec<Projection> {
    let mut out: Vec<Projection> = Vec::new();
    let mut covered: BTreeSet<usize> = BTreeSet::new();
    let mut seen: BTreeSet<BTreeSet<String>> = BTreeSet::new();
    let mut queue: VecDeque<BTreeSet<String>> = VecDeque::from([BTreeSet::new()]);
    let mut runs = 0;
    while let Some(defined) = queue.pop_front() {
        if !seen.insert(defined.clone()) || runs >= MAX_RUNS {
            continue;
        }
        runs += 1;
        let run = preprocess(src, &defined);
        let new = run.active.iter().any(|b| !covered.contains(b));
        if !new && !out.is_empty() {
            continue;
        }
        covered.extend(run.active.iter().copied());
        for name in &run.consulted {
            let mut next = defined.clone();
            if !next.remove(name) {
                next.insert(name.clone());
            }
            queue.push_back(next);
        }
        let all_covered = run.branches.iter().all(|b| covered.contains(b));
        out.push(Projection { defined, run });
        if all_covered && out.len() > 1 && queue.iter().all(|q| seen.contains(q)) {
            break;
        }
    }
    out
}

/// Preprocesses `src` with the external macros in `defined` defined (with unknown text).
pub fn preprocess(src: &str, defined: &BTreeSet<String>) -> Run {
    let mut p = Pp { src, defined, macros: HashMap::new(), run: Run::default(), lines: line_starts(src) };
    p.scan_file();
    p.run
}

/// The tokens of `text` without preprocessing (directives and macro uses are Opaque).
pub fn lex(text: &str) -> Vec<Tok> {
    let lines = line_starts(text);
    let mut out = Vec::new();
    let mut s = Scanner { b: text.as_bytes(), i: 0 };
    while let Some((start, end, kind)) = s.next_token() {
        let (line, col) = position(&lines, text, start);
        out.push(Tok { kind, text: text[start..end].to_owned(), line, col, start, end, expanded: false });
    }
    out
}

fn line_starts(src: &str) -> Vec<usize> {
    let mut v = vec![0];
    v.extend(src.bytes().enumerate().filter(|&(_, c)| c == b'\n').map(|(i, _)| i + 1));
    v
}

fn position(lines: &[usize], src: &str, at: usize) -> (usize, usize) {
    let line = lines.partition_point(|&s| s <= at);
    let col = src[lines[line - 1]..at].chars().count() + 1;
    (line, col)
}

fn ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

fn ident_part(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80
}

const OPS: &[&str] = &[
    "<<<=", ">>>=", "===", "!==", "==?", "!=?", "<<<", ">>>", "<<=", ">>=", "->>", "<->", "|->", "|=>", "#-#", "#=#", "&&&", "==", "!=", "<=",
    ">=", "&&", "||", "**", "<<", ">>", "->", "+:", "-:", "::", "##", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "~&", "~|",
    "~^", "^~", ".*", "@@",
];

/// The character-level scanner shared by the lexer and the preprocessor.
struct Scanner<'a> {
    b: &'a [u8],
    i: usize,
}

impl Scanner<'_> {
    fn peek(&self, k: usize) -> u8 {
        self.b.get(self.i + k).copied().unwrap_or(0)
    }

    /// Skips white space and comments; true when a newline was crossed.
    fn skip_space(&mut self) -> bool {
        let mut newline = false;
        loop {
            match self.peek(0) {
                b'\n' => {
                    newline = true;
                    self.i += 1;
                }
                b' ' | b'\t' | b'\r' | 0x0c | 0x0b => self.i += 1,
                b'/' if self.peek(1) == b'/' => {
                    while self.i < self.b.len() && self.b[self.i] != b'\n' {
                        self.i += 1;
                    }
                }
                b'/' if self.peek(1) == b'*' => {
                    self.i += 2;
                    while self.i < self.b.len() && !(self.b[self.i] == b'*' && self.peek(1) == b'/') {
                        newline |= self.b[self.i] == b'\n';
                        self.i += 1;
                    }
                    self.i = (self.i + 2).min(self.b.len());
                }
                // attribute instance `(* … *)` (not `@(*)`)
                b'(' if self.peek(1) == b'*' && !self.event_star() => {
                    self.i += 2;
                    while self.i < self.b.len() && !(self.b[self.i] == b'*' && self.peek(1) == b')') {
                        if self.b[self.i] == b'"' {
                            self.string();
                            continue;
                        }
                        self.i += 1;
                    }
                    self.i = (self.i + 2).min(self.b.len());
                }
                _ => return newline,
            }
        }
    }

    /// `(*)` in `@(*)`: white space then `)` after the star.
    fn event_star(&self) -> bool {
        let mut k = self.i + 2;
        while k < self.b.len() && matches!(self.b[k], b' ' | b'\t' | b'\r' | b'\n') {
            k += 1;
        }
        self.b.get(k) == Some(&b')')
    }

    fn string(&mut self) {
        self.i += 1;
        while self.i < self.b.len() && self.b[self.i] != b'"' && self.b[self.i] != b'\n' {
            if self.b[self.i] == b'\\' {
                self.i += 1;
            }
            self.i += 1;
        }
        self.i = (self.i + 1).min(self.b.len());
    }

    fn ident(&mut self) {
        while self.i < self.b.len() && ident_part(self.b[self.i]) {
            self.i += 1;
        }
    }

    /// The next token after white space: (start, end, kind). A backquote word is Opaque.
    fn next_token(&mut self) -> Option<(usize, usize, Kind)> {
        self.skip_space();
        let start = self.i;
        let c = self.peek(0);
        if self.i >= self.b.len() {
            return None;
        }
        let kind = match c {
            b'"' => {
                self.string();
                Kind::Str
            }
            b'`' => {
                self.i += 1;
                if ident_start(self.peek(0)) {
                    self.ident();
                } else if matches!(self.peek(0), b'`' | b'"') {
                    self.i += 1;
                } else if self.peek(0) == b'\\' && self.peek(1) == b'`' && self.peek(2) == b'"' {
                    self.i += 3;
                }
                Kind::Opaque
            }
            b'\\' => {
                // escaped identifier: up to white space
                while self.i < self.b.len() && !self.b[self.i].is_ascii_whitespace() {
                    self.i += 1;
                }
                Kind::Ident
            }
            b'$' if ident_part(self.peek(1)) => {
                self.i += 1;
                self.ident();
                Kind::System
            }
            _ if ident_start(c) => {
                self.ident();
                Kind::Ident
            }
            _ if c.is_ascii_digit() || (c == b'\'' && self.based_start()) => {
                self.number();
                Kind::Num
            }
            _ => {
                let rest = &self.b[self.i..];
                let len = OPS.iter().find(|o| rest.starts_with(o.as_bytes())).map(|o| o.len()).unwrap_or_else(|| utf8_len(c));
                self.i += len;
                Kind::Op
            }
        };
        Some((start, self.i, kind))
    }

    /// `'b…`, `'sh…`, `'0`, `'1`, `'x`, `'z` (not `'(` or `'{`).
    fn based_start(&self) -> bool {
        let mut k = 1;
        if matches!(self.peek(k), b's' | b'S') {
            k += 1;
        }
        matches!(self.peek(k), b'b' | b'B' | b'o' | b'O' | b'd' | b'D' | b'h' | b'H') || (k == 1 && matches!(self.peek(1), b'0' | b'1' | b'x' | b'X' | b'z' | b'Z' | b'?') && !ident_part(self.peek(2)))
    }

    fn number(&mut self) {
        // size or decimal / real
        while self.i < self.b.len() && (self.b[self.i].is_ascii_digit() || self.b[self.i] == b'_') {
            self.i += 1;
        }
        if self.peek(0) == b'.' && self.peek(1).is_ascii_digit() {
            self.i += 1;
            while self.i < self.b.len() && (self.b[self.i].is_ascii_digit() || self.b[self.i] == b'_') {
                self.i += 1;
            }
        }
        if matches!(self.peek(0), b'e' | b'E') && (self.peek(1).is_ascii_digit() || (matches!(self.peek(1), b'+' | b'-') && self.peek(2).is_ascii_digit())) {
            self.i += 2;
            while self.i < self.b.len() && (self.b[self.i].is_ascii_digit() || self.b[self.i] == b'_') {
                self.i += 1;
            }
            return;
        }
        // time literal suffix (`10ns`)
        for unit in ["ms", "us", "ns", "ps", "fs", "s"] {
            if self.b[self.i..].starts_with(unit.as_bytes()) && !ident_part(self.peek(unit.len())) {
                self.i += unit.len();
                return;
            }
        }
        // `8 'h ff`: the base may follow the size after white space
        let save = self.i;
        let mut k = self.i;
        while k < self.b.len() && matches!(self.b[k], b' ' | b'\t') {
            k += 1;
        }
        if self.b.get(k) == Some(&b'\'') {
            self.i = k;
            if !self.based_start() {
                self.i = save;
                return;
            }
        }
        if self.peek(0) != b'\'' {
            return;
        }
        self.i += 1;
        if matches!(self.peek(0), b's' | b'S') {
            self.i += 1;
        }
        if matches!(self.peek(0), b'b' | b'B' | b'o' | b'O' | b'd' | b'D' | b'h' | b'H') {
            self.i += 1;
            while matches!(self.peek(0), b' ' | b'\t') {
                self.i += 1;
            }
        }
        while self.i < self.b.len() && (self.b[self.i].is_ascii_alphanumeric() || matches!(self.b[self.i], b'_' | b'?')) {
            self.i += 1;
        }
    }
}

fn utf8_len(c: u8) -> usize {
    match c {
        0xf0..=0xff => 4,
        0xe0..=0xef => 3,
        0xc0..=0xdf => 2,
        _ => 1,
    }
}

/// Conditional group state.
struct Cond {
    /// The enclosing region is active.
    parent: bool,
    /// A branch of this group was taken.
    taken: bool,
    /// The current branch is active.
    active: bool,
}

struct Pp<'a> {
    src: &'a str,
    defined: &'a BTreeSet<String>,
    macros: HashMap<String, Def>,
    run: Run,
    lines: Vec<usize>,
}

/// Where expanded tokens are positioned: the macro use.
#[derive(Clone, Copy)]
struct Origin {
    start: usize,
    end: usize,
}

impl Pp<'_> {
    fn scan_file(&mut self) {
        let src = self.src;
        let mut conds: Vec<Cond> = Vec::new();
        let mut s = Scanner { b: src.as_bytes(), i: 0 };
        loop {
            let active = conds.last().map(|c| c.active).unwrap_or(true);
            s.skip_space();
            if s.i >= s.b.len() {
                break;
            }
            if s.peek(0) == b'`' && ident_start(s.peek(1)) {
                let at = s.i;
                s.i += 1;
                let name_start = s.i;
                s.ident();
                let name = src[name_start..s.i].to_owned();
                match name.as_str() {
                    "ifdef" | "ifndef" => {
                        let m = word(&mut s, src);
                        let value = if active { self.is_defined(&m) } else { false };
                        let truth = if name == "ifdef" { value } else { !value };
                        let on = active && truth;
                        self.run.branches.insert(at);
                        if on {
                            self.run.active.insert(at);
                        }
                        conds.push(Cond { parent: active, taken: on, active: on });
                    }
                    "elsif" => {
                        let m = word(&mut s, src);
                        self.run.branches.insert(at);
                        match conds.last().map(|c| c.parent && !c.taken) {
                            Some(reach) => {
                                let on = reach && self.is_defined(&m);
                                let c = conds.last_mut().unwrap();
                                c.active = on;
                                c.taken |= on;
                                if on {
                                    self.run.active.insert(at);
                                }
                            }
                            None => self.run.errors.push(format!("`elsif without `ifdef at {at}")),
                        }
                    }
                    "else" => {
                        self.run.branches.insert(at);
                        if let Some(c) = conds.last_mut() {
                            let on = c.parent && !c.taken;
                            c.active = on;
                            c.taken |= on;
                            if on {
                                self.run.active.insert(at);
                            }
                        } else {
                            self.run.errors.push(format!("`else without `ifdef at {at}"));
                        }
                    }
                    "endif" => {
                        if conds.pop().is_none() {
                            self.run.errors.push(format!("`endif without `ifdef at {at}"));
                        }
                    }
                    _ if !active => {
                        // inactive text: only conditionals matter; a `define body is skipped
                        // with its continuations
                        if name == "define" {
                            define_text(&mut s, src);
                        }
                    }
                    "define" => {
                        let m = word(&mut s, src);
                        let params = if s.peek(0) == b'(' { Some(formal_params(&mut s, src)) } else { None };
                        let body = define_text(&mut s, src);
                        self.macros.insert(m, Def::Defined(Macro { params, body }));
                    }
                    "undef" => {
                        let m = word(&mut s, src);
                        self.macros.insert(m, Def::Undefined);
                    }
                    "undefineall" => {
                        for v in self.macros.values_mut() {
                            *v = Def::Undefined;
                        }
                    }
                    "include" => {
                        s.skip_space();
                        let (line, col) = position(&self.lines, src, at);
                        let name = if s.peek(0) == b'"' {
                            let b = s.i;
                            s.string();
                            src[b + 1..s.i.saturating_sub(1).max(b + 1)].to_owned()
                        } else if s.peek(0) == b'<' {
                            let b = s.i;
                            while s.i < s.b.len() && s.b[s.i] != b'>' && s.b[s.i] != b'\n' {
                                s.i += 1;
                            }
                            s.i = (s.i + 1).min(s.b.len());
                            src[b + 1..s.i.saturating_sub(1).max(b + 1)].to_owned()
                        } else {
                            String::new()
                        };
                        self.run.includes.push(Include { name, line, col, at: self.run.tokens.len() });
                    }
                    "timescale" | "line" | "pragma" | "begin_keywords" | "default_decay_time" | "default_trireg_strength" | "delay_mode_distributed"
                    | "delay_mode_path" | "delay_mode_unit" | "delay_mode_zero" => {
                        // the rest of the line
                        while s.i < s.b.len() && s.b[s.i] != b'\n' {
                            s.i += 1;
                        }
                    }
                    "default_nettype" | "unconnected_drive" => {
                        word(&mut s, src);
                    }
                    "error" => {
                        // IEEE 1800-2023 §22.5.1: the configuration is invalid
                        s.skip_space();
                        let msg = if s.peek(0) == b'"' {
                            let b = s.i;
                            s.string();
                            src[b..s.i].to_owned()
                        } else {
                            String::new()
                        };
                        self.run.errors.push(format!("`error {msg}"));
                    }
                    "resetall" | "celldefine" | "endcelldefine" | "nounconnected_drive" | "end_keywords" | "protect" | "endprotect" => {}
                    "__LINE__" => {
                        let (line, col) = position(&self.lines, src, at);
                        self.run.tokens.push(Tok { kind: Kind::Num, text: line.to_string(), line, col, start: at, end: s.i, expanded: true });
                    }
                    "__FILE__" => {
                        let (line, col) = position(&self.lines, src, at);
                        self.run.tokens.push(Tok { kind: Kind::Str, text: "\"\"".into(), line, col, start: at, end: s.i, expanded: true });
                    }
                    _ => {
                        let origin = Origin { start: at, end: s.i };
                        self.use_macro(&name, &mut s, src, origin, 0);
                    }
                }
                continue;
            }
            let Some((start, end, kind)) = s.next_token() else { break };
            if active {
                let (line, col) = position(&self.lines, src, start);
                self.run.tokens.push(Tok { kind, text: src[start..end].to_owned(), line, col, start, end, expanded: false });
            }
        }
        if !conds.is_empty() {
            self.run.errors.push("unterminated `ifdef".into());
        }
    }

    /// A condition on `name`: the file's own state, else the configuration (consulted).
    fn is_defined(&mut self, name: &str) -> bool {
        match self.macros.get(name) {
            Some(Def::Defined(_)) => true,
            Some(Def::Undefined) => false,
            None => {
                self.run.consulted.insert(name.to_owned());
                self.defined.contains(name)
            }
        }
    }

    /// Expands a use of `name` whose arguments (if any) follow in `s`.
    fn use_macro(&mut self, name: &str, s: &mut Scanner, text: &str, origin: Origin, depth: usize) {
        let m = match self.macros.get(name) {
            Some(Def::Defined(m)) => m.clone(),
            _ => {
                // not defined by the file (command line, an included file: A-VLOG-2): its
                // text is unknown, the use stays opaque
                let (line, col) = position(&self.lines, self.src, origin.start);
                self.run.opaque.insert(name.to_owned());
                self.run.tokens.push(Tok { kind: Kind::Opaque, text: format!("`{name}"), line, col, start: origin.start, end: origin.end, expanded: false });
                return;
            }
        };
        let body = match &m.params {
            None => m.body.clone(),
            Some(params) => {
                // actual arguments: `(` after optional white space
                let save = s.i;
                s.skip_space();
                if s.peek(0) != b'(' {
                    s.i = save;
                    self.run.errors.push(format!("macro `{name} without arguments"));
                    return;
                }
                let args = actual_args(s, text);
                let origin_end = if depth == 0 { s.i } else { origin.end };
                let origin = Origin { start: origin.start, end: origin_end };
                let mut values: HashMap<&str, String> = HashMap::new();
                for (k, (p, default)) in params.iter().enumerate() {
                    let arg = args.get(k).map(|a| a.trim().to_owned()).filter(|a| !a.is_empty());
                    let value = arg.or_else(|| default.clone()).unwrap_or_default();
                    values.insert(p.as_str(), value);
                }
                let expanded = substitute(&m.body, &values);
                return self.expand_text(&expanded, origin, depth);
            }
        };
        self.expand_text(&body, origin, depth);
    }

    /// Scans macro-expanded text: tokens positioned at the use; nested uses expanded.
    fn expand_text(&mut self, text: &str, origin: Origin, depth: usize) {
        if depth >= MAX_DEPTH {
            self.run.errors.push("macro expansion too deep".into());
            return;
        }
        let (line, col) = position(&self.lines, self.src, origin.start);
        let text = text.to_owned();
        let mut s = Scanner { b: text.as_bytes(), i: 0 };
        loop {
            s.skip_space();
            if s.i >= s.b.len() {
                break;
            }
            if s.peek(0) == b'`' && ident_start(s.peek(1)) {
                s.i += 1;
                let b = s.i;
                s.ident();
                let name = text[b..s.i].to_owned();
                match name.as_str() {
                    "__LINE__" => self.run.tokens.push(Tok { kind: Kind::Num, text: line.to_string(), line, col, start: origin.start, end: origin.end, expanded: true }),
                    "__FILE__" => self.run.tokens.push(Tok { kind: Kind::Str, text: "\"\"".into(), line, col, start: origin.start, end: origin.end, expanded: true }),
                    _ => self.use_macro(&name, &mut s, &text, origin, depth + 1),
                }
                continue;
            }
            let Some((start, end, kind)) = s.next_token() else { break };
            self.run.tokens.push(Tok { kind, text: text[start..end].to_owned(), line, col, start: origin.start, end: origin.end, expanded: true });
        }
    }
}

/// The identifier after white space on the directive's line.
fn word(s: &mut Scanner, src: &str) -> String {
    while matches!(s.peek(0), b' ' | b'\t') {
        s.i += 1;
    }
    let b = s.i;
    if s.peek(0) == b'\\' {
        while s.i < s.b.len() && !s.b[s.i].is_ascii_whitespace() {
            s.i += 1;
        }
    } else {
        s.ident();
    }
    src[b..s.i].to_owned()
}

/// `(a, b = default)` right after a macro name.
fn formal_params(s: &mut Scanner, src: &str) -> Vec<(String, Option<String>)> {
    s.i += 1;
    let b = s.i;
    let mut depth = 0;
    while s.i < s.b.len() {
        match s.b[s.i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' if depth > 0 => depth -= 1,
            b')' => break,
            b'"' => {
                s.string();
                continue;
            }
            _ => {}
        }
        s.i += 1;
    }
    let inner = &src[b..s.i];
    s.i = (s.i + 1).min(s.b.len());
    split_top(inner)
        .into_iter()
        .map(|p| match p.split_once('=') {
            Some((n, d)) => (n.trim().to_owned(), Some(d.trim().to_owned())),
            None => (p.trim().to_owned(), None),
        })
        .collect()
}

/// The body of a `define: the rest of the line with backslash continuations, comments
/// removed.
fn define_text(s: &mut Scanner, src: &str) -> String {
    let mut out = String::new();
    while s.i < s.b.len() {
        let c = s.b[s.i];
        if c == b'\n' {
            break;
        }
        if c == b'\\' && (s.peek(1) == b'\n' || (s.peek(1) == b'\r' && s.peek(2) == b'\n')) {
            out.push('\n');
            s.i += if s.peek(1) == b'\n' { 2 } else { 3 };
            continue;
        }
        if c == b'/' && s.peek(1) == b'/' {
            while s.i < s.b.len() && s.b[s.i] != b'\n' {
                s.i += 1;
            }
            // a one-line comment is not part of the macro text, the escaped newline that
            // ends it still continues the definition (`// note \` inside a multi-line `define)
            let end = if s.i > 0 && s.b[s.i - 1] == b'\r' { s.i - 1 } else { s.i };
            if s.i < s.b.len() && end > 0 && s.b[end - 1] == b'\\' {
                out.push('\n');
                s.i += 1;
                continue;
            }
            break;
        }
        if c == b'/' && s.peek(1) == b'*' {
            let b = s.i;
            s.i += 2;
            while s.i < s.b.len() && !(s.b[s.i] == b'*' && s.peek(1) == b'/') {
                s.i += 1;
            }
            s.i = (s.i + 2).min(s.b.len());
            let _ = b;
            out.push(' ');
            continue;
        }
        if c == b'"' {
            let b = s.i;
            s.string();
            out.push_str(&src[b..s.i]);
            continue;
        }
        let len = utf8_len(c);
        out.push_str(&src[s.i..(s.i + len).min(s.b.len())]);
        s.i += len;
    }
    out.trim().to_owned()
}

/// Actual arguments of a macro use at `(`: top-level comma separated, balanced brackets and
/// strings respected.
fn actual_args(s: &mut Scanner, text: &str) -> Vec<String> {
    s.i += 1;
    let b = s.i;
    let mut depth = 0;
    while s.i < s.b.len() {
        match s.b[s.i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' if depth > 0 => depth -= 1,
            b')' => break,
            b'"' => {
                s.string();
                continue;
            }
            b'/' if s.peek(1) == b'/' || s.peek(1) == b'*' => {
                s.skip_space();
                continue;
            }
            _ => {}
        }
        s.i += 1;
    }
    let inner = text[b..s.i.min(text.len())].to_owned();
    s.i = (s.i + 1).min(s.b.len());
    split_top(&inner)
}

fn split_top(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '"' => {
                cur.push(c);
                while let Some(d) = chars.next() {
                    cur.push(d);
                    if d == '\\' {
                        if let Some(e) = chars.next() {
                            cur.push(e);
                        }
                        continue;
                    }
                    if d == '"' {
                        break;
                    }
                }
                continue;
            }
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !(out.is_empty() && cur.trim().is_empty()) {
        out.push(cur);
    }
    out
}

/// Formal parameters replaced by their values; `` `` `` pastes, `` `" `` quotes (with
/// substitution inside), `` `\`" `` is an escaped quote.
fn substitute(body: &str, values: &HashMap<&str, String>) -> String {
    let b = body.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    let mut in_string = false;
    while i < b.len() {
        let c = b[i];
        if c == b'`' && b.get(i + 1) == Some(&b'`') {
            // paste: delimits lexical tokens without introducing white space (IEEE 1800-2017 §22.5.1);
            // white space written next to it stays (`covergroup ``N``_cg`)
            i += 2;
            continue;
        }
        if c == b'`' && b.get(i + 1) == Some(&b'"') {
            out.push('"');
            in_string = !in_string;
            i += 2;
            continue;
        }
        if c == b'`' && b.get(i + 1) == Some(&b'\\') && b.get(i + 2) == Some(&b'`') && b.get(i + 3) == Some(&b'"') {
            out.push_str("\\\"");
            i += 4;
            continue;
        }
        if c == b'"' && !in_string {
            // a plain string: copied without substitution
            let start = i;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(b.len());
            out.push_str(&body[start..i]);
            continue;
        }
        if ident_start(c) || (c == b'`' && b.get(i + 1).is_some_and(|&d| ident_start(d))) {
            let start = i;
            if c == b'`' {
                i += 1;
            }
            while i < b.len() && ident_part(b[i]) {
                i += 1;
            }
            let word = &body[start..i];
            match values.get(word) {
                Some(v) if c != b'`' => out.push_str(v),
                _ => out.push_str(word),
            }
            continue;
        }
        let len = utf8_len(c);
        out.push_str(&body[i..(i + len).min(b.len())]);
        i += len;
    }
    out
}

/// The text of a projection's tokens (for the `verilator -E` comparison).
pub fn token_texts(run: &Run) -> Vec<String> {
    run.tokens.iter().map(|t| t.text.clone()).collect()
}

/// External macros the file consults in any projection.
pub fn externals(projections: &[Projection]) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for p in projections {
        for n in &p.run.consulted {
            *out.entry(n.clone()).or_insert(0) += 1;
        }
    }
    out
}

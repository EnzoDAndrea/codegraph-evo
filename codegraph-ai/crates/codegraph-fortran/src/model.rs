// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Fortran statement
//! scanner. Logical statements are rebuilt from fixed or free source form (comments,
//! continuations, `;`, CPP lines) and only the statements the graph uses are recognised:
//! program units and procedures with their nesting, interfaces, USE/INCLUDE, the
//! declarations that decide whether `f(...)` is data, and call sites (CALL and function
//! references) with the scope chain `fortran_bindings` resolves across files.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Form {
    Fixed,
    Free,
}

/// fparser's `get_source_info_str` rule, CPP lines, `!` comment
/// lines and DEC tab-format lines (a tab in columns 1-6) ignored: free when a line has a
/// non-digit in columns 1-5 after a first character other than `c`, `*`, `!`, or ends
/// with `&`.
pub fn source_form(text: &str) -> Form {
    let mut considered = 0;
    for line in text.split('\n') {
        let line = line.trim_end();
        let trimmed = line.trim_start();
        if line.is_empty() || trimmed.starts_with('!') || trimmed.starts_with('#') {
            continue;
        }
        considered += 1;
        if considered > 10000 {
            break;
        }
        if line.ends_with('&') {
            return Form::Free;
        }
        let head: Vec<char> = line.chars().take(5).collect();
        if line.chars().take(6).any(|c| c == '\t') || matches!(head[0].to_ascii_lowercase(), 'c' | '*' | '!') {
            continue;
        }
        if let Some(c) = head[1..].iter().find(|c| !c.is_whitespace()) {
            if !c.is_ascii_digit() {
                return Form::Free;
            }
        }
    }
    Form::Fixed
}

/// One logical statement: code text (comments and continuation marks removed) with the
/// source byte offset of every text byte.
#[derive(Debug, Clone)]
pub struct Stmt {
    pub text: String,
    pub offs: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cpp {
    If,
    Else,
    Endif,
    Include(String),
    Other,
}

#[derive(Debug, Clone)]
pub enum Item {
    Stmt(Stmt),
    Cpp(Cpp, usize),
}

impl Item {
    fn start(&self) -> usize {
        match self {
            Item::Stmt(s) => s.offs.first().copied().unwrap_or(0),
            Item::Cpp(_, at) => *at,
        }
    }
}

#[derive(Default)]
struct Builder {
    text: String,
    offs: Vec<usize>,
    quote: Option<char>,
}

impl Builder {
    fn push(&mut self, c: char, at: usize) {
        for _ in 0..c.len_utf8() {
            self.offs.push(at);
        }
        self.text.push(c);
    }
    fn finish(&mut self, items: &mut Vec<Item>) {
        if !self.text.trim().is_empty() {
            items.push(Item::Stmt(Stmt { text: std::mem::take(&mut self.text), offs: std::mem::take(&mut self.offs) }));
        }
        self.text.clear();
        self.offs.clear();
        self.quote = None;
    }
}

fn cpp_directive(rest: &str) -> Cpp {
    let rest = rest.trim_start_matches('#').trim_start();
    let word: String = rest.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    match word.as_str() {
        "if" | "ifdef" | "ifndef" => Cpp::If,
        "elif" | "else" => Cpp::Else,
        "endif" => Cpp::Endif,
        "include" => {
            let arg = rest[word.len()..].trim();
            let path = arg.trim_start_matches(['"', '<']).split(['"', '>']).next().unwrap_or("").to_string();
            Cpp::Include(path)
        }
        _ => Cpp::Other,
    }
}

/// Physical lines with their byte offset (line terminator excluded, `\r` stripped).
fn physical_lines(text: &str) -> Vec<(usize, &str)> {
    let mut lines = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let body = body.strip_suffix('\r').unwrap_or(body);
        lines.push((at, body));
        at += line.len();
    }
    lines
}

/// Scans `chars` (with byte offsets) into the builder: strings, `!` comments, `;`
/// separators. Returns true when a free-form `&` continuation ends the line.
fn scan_code(b: &mut Builder, items: &mut Vec<Item>, chars: &[(usize, char)], free: bool) -> bool {
    let mut i = 0;
    while i < chars.len() {
        let (at, c) = chars[i];
        if let Some(q) = b.quote {
            if free && c == '&' && chars[i + 1..].iter().all(|(_, c)| c.is_whitespace()) {
                return true;
            }
            b.push(c, at);
            if c == q {
                if chars.get(i + 1).map(|x| x.1) == Some(q) {
                    b.push(q, chars[i + 1].0);
                    i += 2;
                    continue;
                }
                b.quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '!' => return false,
            '\'' | '"' => {
                b.quote = Some(c);
                b.push(c, at);
            }
            ';' => b.finish(items),
            '&' if free => {
                let rest: String = chars[i + 1..].iter().map(|x| x.1).collect();
                let rest = rest.trim_start();
                if rest.is_empty() || rest.starts_with('!') {
                    return true;
                }
                b.push(c, at);
            }
            _ => b.push(c, at),
        }
        i += 1;
    }
    false
}

pub fn statements(text: &str, form: Form) -> Vec<Item> {
    let mut items = Vec::new();
    let mut b = Builder::default();
    let lines = physical_lines(text);
    let mut pending = false; // free form: the previous line ended with `&`
    let mut cpp_continued = false;
    for (at, line) in lines {
        if cpp_continued {
            cpp_continued = line.ends_with('\\');
            continue;
        }
        let trimmed = line.trim_start();
        let directive = match form {
            Form::Free => trimmed.starts_with('#'),
            Form::Fixed => trimmed.starts_with('#') && line.len() - trimmed.len() < 5,
        };
        if directive {
            items.push(Item::Cpp(cpp_directive(trimmed), at));
            cpp_continued = line.ends_with('\\');
            continue;
        }
        let chars: Vec<(usize, char)> = line.char_indices().map(|(i, c)| (at + i, c)).collect();
        match form {
            Form::Free => {
                let first = chars.iter().position(|(_, c)| !c.is_whitespace());
                let Some(mut start) = first else { continue };
                if chars[start].1 == '!' {
                    continue;
                }
                if pending {
                    if chars[start].1 == '&' {
                        start += 1;
                    }
                } else {
                    b.finish(&mut items);
                }
                pending = scan_code(&mut b, &mut items, &chars[start..], true);
                if !pending {
                    b.finish(&mut items);
                }
            }
            Form::Fixed => {
                let Some(&(_, first)) = chars.first() else { continue };
                if matches!(first, 'c' | 'C' | '*' | '!' | 'd' | 'D') {
                    continue;
                }
                // Columns: tab format (DEC) or columns 1-5 label, 6 continuation, 7-72 text.
                let (continuation, text_start, limit) = if let Some(tab) = chars.iter().take(6).position(|(_, c)| *c == '\t') {
                    match chars.get(tab + 1) {
                        Some((_, d)) if ('1'..='9').contains(d) => (true, tab + 2, tab + 2 + 66),
                        _ => (false, tab + 1, tab + 1 + 66),
                    }
                } else {
                    let label: String = chars.iter().take(5).map(|x| x.1).collect();
                    if label.trim_start().starts_with('!') {
                        continue;
                    }
                    let cont = chars.get(5).map(|x| x.1).is_some_and(|c| c != ' ' && c != '0');
                    (cont, 6.min(chars.len()), 72)
                };
                let body = &chars[text_start.min(chars.len())..limit.min(chars.len())];
                if !continuation {
                    if body.iter().all(|(_, c)| c.is_whitespace()) && chars.iter().take(5).all(|(_, c)| c.is_whitespace()) {
                        continue;
                    }
                    b.finish(&mut items);
                }
                scan_code(&mut b, &mut items, body, false);
            }
        }
    }
    b.finish(&mut items);
    // A statement continued across directive lines is ordered by its first character.
    items.sort_by_key(|item| item.start());
    items
}

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Name(String),
    Num,
    Str,
    Op(String),
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub start: usize, // byte index in the statement text
    pub end: usize,
}

const DOT_OPS: [&str; 13] = ["eq", "ne", "lt", "le", "gt", "ge", "and", "or", "not", "eqv", "neqv", "true", "false"];

fn dot_operator(bytes: &[u8], i: usize) -> Option<usize> {
    // `.name.` starting at i
    let mut j = i + 1;
    while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
        j += 1;
    }
    (j > i + 1 && j < bytes.len() && bytes[j] == b'.').then_some(j + 1)
}

pub fn tokenize(text: &str) -> Vec<Token> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if c.is_ascii_alphabetic() || c == b'_' || c == b'$' || c >= 0x80 {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$' || bytes[i] >= 0x80) {
                i += 1;
            }
            out.push(Token { tok: Tok::Name(text[start..i].to_ascii_lowercase()), start, end: i });
        } else if c.is_ascii_digit() || (c == b'.' && bytes.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'.' {
                let op = dot_operator(bytes, i).filter(|&j| DOT_OPS.contains(&text[i + 1..j - 1].to_ascii_lowercase().as_str()));
                if op.is_none() {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            if i < bytes.len() && matches!(bytes[i].to_ascii_lowercase(), b'e' | b'd' | b'q') {
                let mut j = i + 1;
                if j < bytes.len() && matches!(bytes[j], b'+' | b'-') {
                    j += 1;
                }
                if j < bytes.len() && bytes[j].is_ascii_digit() {
                    i = j;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            if i < bytes.len() && bytes[i] == b'_' {
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            out.push(Token { tok: Tok::Num, start, end: i });
        } else if c == b'\'' || c == b'"' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == c {
                    if bytes.get(i + 1) == Some(&c) {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(Token { tok: Tok::Str, start, end: i });
        } else if c == b'.' {
            if let Some(j) = dot_operator(bytes, i) {
                out.push(Token { tok: Tok::Op(text[i..j].to_ascii_lowercase()), start, end: j });
                i = j;
            } else {
                out.push(Token { tok: Tok::Op(".".into()), start, end: i + 1 });
                i += 1;
            }
        } else {
            let two = if i + 2 <= text.len() && text.is_char_boundary(i + 2) { &text[i..i + 2] } else { "" };
            let op = if ["::", "=>", "**", "//", "==", "/=", "<=", ">=", "(/", "/)"].contains(&two) {
                two.to_string()
            } else {
                (c as char).to_string()
            };
            i += op.len();
            out.push(Token { tok: Tok::Op(op), start, end: i });
        }
    }
    out
}

fn name(t: Option<&Token>) -> Option<&str> {
    match t.map(|t| &t.tok) {
        Some(Tok::Name(n)) => Some(n.as_str()),
        _ => None,
    }
}

fn op(t: Option<&Token>, o: &str) -> bool {
    matches!(t.map(|t| &t.tok), Some(Tok::Op(x)) if x == o)
}

/// Index after the parenthesis group that starts at `i` (`(` or `(/`).
fn skip_group(t: &[Token], i: usize) -> usize {
    let mut depth = 0i32;
    let mut j = i;
    while j < t.len() {
        match &t[j].tok {
            Tok::Op(o) if o == "(" || o == "(/" || o == "[" => depth += 1,
            Tok::Op(o) if o == ")" || o == "/)" || o == "]" => {
                depth -= 1;
                if depth == 0 {
                    return j + 1;
                }
            }
            _ => {}
        }
        j += 1;
    }
    t.len()
}

/// The tokens inside the parenthesis group opening at `i` (safe on unclosed groups).
fn inner(t: &[Token], i: usize) -> &[Token] {
    let end = skip_group(t, i);
    let close = if end > i + 1 && end <= t.len() && matches!(&t[end - 1].tok, Tok::Op(o) if o == ")" || o == "/)" || o == "]") { end - 1 } else { end };
    &t[(i + 1).min(close)..close]
}

/// Top-level (depth 0) token positions matching `pred`.
fn top_level(t: &[Token], pred: impl Fn(&Tok) -> bool) -> Vec<usize> {
    let mut depth = 0i32;
    let mut out = Vec::new();
    for (i, tok) in t.iter().enumerate() {
        match &tok.tok {
            Tok::Op(o) if o == "(" || o == "(/" || o == "[" => depth += 1,
            Tok::Op(o) if o == ")" || o == "/)" || o == "]" => depth -= 1,
            other if depth == 0 && pred(other) => out.push(i),
            _ => {}
        }
    }
    out
}

/// `designator = …` / `designator => …`: the index of the assignment operator.
fn assignment(t: &[Token]) -> Option<usize> {
    let k = *top_level(t, |x| matches!(x, Tok::Op(o) if o == "=" || o == "=>")).first()?;
    let mut i = 0;
    name(t.first())?;
    i += 1;
    while i < k {
        if op(t.get(i), "(") {
            i = skip_group(t, i);
        } else if op(t.get(i), "%") && name(t.get(i + 1)).is_some() {
            i += 2;
        } else {
            return None;
        }
    }
    Some(k)
}

fn split_top(t: &[Token]) -> Vec<&[Token]> {
    let mut parts = Vec::new();
    let mut start = 0;
    for i in top_level(t, |x| matches!(x, Tok::Op(o) if o == ",")) {
        parts.push(&t[start..i]);
        start = i + 1;
    }
    parts.push(&t[start..]);
    parts
}

#[derive(Debug, Clone, Default)]
pub struct Use {
    pub module: String,
    pub only: Option<Vec<String>>,   // local names
    pub renames: Vec<(String, String)>, // (local, remote)
    pub line: usize,
}

impl Use {
    fn json(&self) -> Value {
        json!({"module": self.module, "only": self.only,
               "renames": self.renames.iter().map(|(l, r)| json!([l, r])).collect::<Vec<_>>()})
    }
    /// The remote name this USE could make visible as `local`.
    fn provides(&self, local: &str) -> Option<String> {
        if let Some((_, remote)) = self.renames.iter().find(|(l, _)| l == local) {
            return Some(remote.clone());
        }
        // A renamed entity is not also accessible by its own name unless listed.
        if self.renames.iter().any(|(_, r)| r == local) && self.only.is_none() {
            return None;
        }
        match &self.only {
            Some(only) => only.iter().any(|n| n == local).then(|| local.to_string()),
            None => Some(local.to_string()),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Unit {
    pub kind: &'static str, // program, module, submodule, blockdata, subroutine, function, procedure
    pub name: String,
    pub lc: String,
    pub line_start: usize,
    pub line_end: usize,
    pub parent: Option<usize>,
    pub signature: String,
    pub implicit: bool,
    pub closed: bool,
    pub fragment: bool,
    pub args: Vec<String>,
    pub result: Option<String>,
    pub entries: Vec<String>,
    pub uses: Vec<Use>,
    pub includes: usize,
    pub arrays: HashSet<String>,
    pub scalars: HashSet<String>,
    pub externals: HashSet<String>,
    pub intrinsics: HashSet<String>,
    pub generics: HashSet<String>,
    pub types: HashSet<String>,
    pub stmt_functions: HashSet<String>,
    pub proc_pointers: HashSet<String>,
    /// what each procedure pointer is given (`p => f`); `` for anything that is not a name, for a
    /// pointer passed as an argument or given a value in an internal procedure
    pub pointer_targets: HashMap<String, Vec<String>>,
    /// the derived type of the variables declared `type(t)` / `class(t)`; the variables a SELECT TYPE
    /// or an ASSOCIATE may give another type
    pub typed: HashMap<String, String>,
    pub retyped: HashSet<String>,
    /// the written intrinsic type of the scalars, the names declared `class(t)` and the optional
    /// arguments; the specific procedures of each generic (`gen`, `operator(.add.)`), `?` for an interface body
    pub intrinsic_types: HashMap<String, String>,
    pub polymorphic: HashSet<String>,
    pub optionals: HashSet<String>,
    pub specifics: HashMap<String, Vec<String>>,
    pub publics: HashSet<String>,
    pub privates: HashSet<String>,
    pub default_private: bool,
    pub exec_started: bool,
}

impl Unit {
    pub fn is_procedure(&self) -> bool {
        matches!(self.kind, "subroutine" | "function" | "procedure" | "program")
    }
}

#[derive(Debug, Clone)]
pub struct Include {
    pub unit: Option<usize>,
    pub path: String,
    pub line: usize,
    pub cpp: bool,
}

#[derive(Debug, Clone)]
pub struct Site {
    pub unit: usize,
    pub kind: &'static str, // call | function | operator | value (a procedure named, not called)
    /// the type of each argument, as far as it is written (`select_specific`)
    pub args: Vec<String>,
    pub name: String,       // as written
    pub lc: String,
    pub line: usize,
    pub start: usize,
    pub end: usize,
    /// In-file target, or the reason/lookup chain left to `fortran_bindings`.
    pub resolution: Result<usize, Value>,
}

/// `call x%a%m(…)` or `x%a%m(…)`: a type-bound procedure, or (without `call`) an array component.
#[derive(Debug, Clone)]
pub struct MemberRef {
    pub unit: usize,
    pub kind: &'static str, // call | function
    /// the variable, the components and the last name, lower case
    pub names: Vec<String>,
    pub line: usize,
    pub start: usize,
    pub end: usize,
    /// The type the variable is declared with, and that type in this file or its lookup chain.
    pub ty: Option<(String, Result<usize, Value>)>,
}

/// a function or subroutine body of an `interface` block: the declaration of an external, dummy or
/// abstract procedure, not a unit. Kept apart from `units`: never a resolution target.
#[derive(Debug, Clone)]
pub struct InterfaceBody {
    /// The unit whose specification part holds the interface block (None outside every unit).
    pub host: Option<usize>,
    /// function | subroutine
    pub kind: &'static str,
    pub name: String,
    pub lc: String,
    /// The block: `interface` (explicit or generic) or `abstract`.
    pub interface: &'static str,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
}

/// a derived-type definition (`type [, attributes ::] name`).
#[derive(Debug, Clone)]
pub struct DerivedType {
    /// The unit whose specification part defines the type (None outside every unit).
    pub host: Option<usize>,
    pub name: String,
    pub lc: String,
    /// `extends(base)`, lower case.
    pub extends: Option<String>,
    pub abstract_: bool,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    /// The base type in this file, or the reason/lookup chain left to `fortran_bindings`.
    pub base: Option<Result<usize, Value>>,
    /// `procedure :: m => target` (`None`: deferred), `generic :: g => a, b`, `type(t) :: c`
    pub procedures: Vec<(String, Option<String>)>,
    pub generics: Vec<(String, Vec<String>)>,
    pub components: Vec<(String, String)>,
    pub component_types: Vec<Result<usize, Value>>,
    contains: bool,
}

/// a named generic interface block (`interface name … end interface`).
#[derive(Debug, Clone)]
pub struct GenericInterface {
    pub host: Option<usize>,
    pub name: String,
    pub lc: String,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Debug, Default)]
pub struct Model {
    /// interface bodies (declarations without a body).
    pub interface_bodies: Vec<InterfaceBody>,
    /// derived types.
    pub derived_types: Vec<DerivedType>,
    /// named generic interfaces.
    pub generic_interfaces: Vec<GenericInterface>,
    pub form: Option<Form>,
    /// Statements outside any unit that no END closes (included fragments, non-Fortran
    /// files): not a main program.
    pub unparsed_statements: usize,
    pub units: Vec<Unit>,
    pub includes: Vec<Include>,
    pub sites: Vec<Site>,
    pub member_refs: Vec<MemberRef>,
}

const TYPE_WORDS: [&str; 8] = ["integer", "real", "complex", "logical", "character", "doubleprecision", "doublecomplex", "byte"];
const PREFIX_WORDS: [&str; 7] = ["recursive", "pure", "elemental", "impure", "module", "non_recursive", "simple"];

#[derive(Clone)]
enum Frame {
    Unit { unit: usize, contains: bool },
    Interface { abstract_: bool, generic: Option<usize>, key: Option<String> },
    Type(Option<usize>),
    Construct, // BLOCK / ASSOCIATE / SELECT TYPE: names declared there are data
}

struct Analyzer {
    line_starts: Vec<usize>,
    model: Model,
    stack: Vec<Frame>,
    // Interface bodies are scopes that produce no unit.
    shadow: Vec<Unit>,
    cpp: Vec<(Vec<Frame>, Option<Vec<Frame>>, usize, usize)>, // (state at #if, state after the first branch, shadow len, units len)
    // Units a later CPP branch opened as alternatives of the first branch's open units.
    merged: HashMap<usize, usize>,
    statements_in: HashMap<usize, usize>,
    /// per interface body (index of `shadow`), its declaration in `model.interface_bodies`.
    bodies: HashMap<usize, usize>,
}

fn line_of(starts: &[usize], at: usize) -> usize {
    starts.partition_point(|&s| s <= at)
}

/// Normalises glued keywords (`endsubroutine`, `doubleprecision`, `blockdata`, …) into
/// separate words so free and fixed form compare alike.
fn words(t: &[Token]) -> Vec<String> {
    let mut out = Vec::new();
    for tok in t.iter().take(4) {
        let Tok::Name(n) = &tok.tok else { break };
        let mut s = n.as_str();
        if let Some(rest) = s.strip_prefix("end").filter(|r| ["subroutine", "function", "program", "module", "submodule", "blockdata", "block", "interface", "type", "procedure", "do", "if", "select", "where", "forall", "associate", "critical", "enum", "team"].contains(r)) {
            out.push("end".to_string());
            s = rest;
        }
        match s {
            "blockdata" => out.extend(["block".into(), "data".into()]),
            "doubleprecision" => out.extend(["double".into(), "precision".into()]),
            "doublecomplex" => out.extend(["double".into(), "complex".into()]),
            other => out.push(other.to_string()),
        }
    }
    out
}

impl Analyzer {
    fn line(&self, offs: &[usize], index: usize) -> usize {
        line_of(&self.line_starts, offs.get(index).copied().unwrap_or(0))
    }

    fn current_unit(&self) -> Option<usize> {
        self.stack.iter().rev().find_map(|f| match f {
            Frame::Unit { unit, .. } => Some(*unit),
            _ => None,
        })
    }

    fn in_interface(&self) -> bool {
        self.stack.iter().any(|f| matches!(f, Frame::Interface { .. }))
    }

    /// The scope a declaration belongs to: the innermost unit or interface body.
    fn scope_mut(&mut self) -> Option<&mut Unit> {
        match self.stack.last() {
            Some(Frame::Unit { unit, .. }) if *unit >= SHADOW => {
                let i = *unit - SHADOW;
                self.shadow.get_mut(i)
            }
            _ => {
                let unit = self.current_unit()?;
                if unit >= SHADOW {
                    return self.shadow.get_mut(unit - SHADOW);
                }
                self.model.units.get_mut(unit)
            }
        }
    }

    fn real_unit(&self) -> Option<usize> {
        self.current_unit().filter(|u| *u < SHADOW)
    }

    /// The innermost unit that is not an interface body (INCLUDE owner).
    fn enclosing_unit(&self) -> Option<usize> {
        self.stack.iter().rev().find_map(|f| match f {
            Frame::Unit { unit, .. } if *unit < SHADOW => Some(*unit),
            _ => None,
        })
    }

    fn cpp(&mut self, d: Cpp, at: usize) {
        match d {
            Cpp::If => self.cpp.push((self.stack.clone(), None, self.shadow.len(), self.model.units.len())),
            Cpp::Else => {
                if self.cpp.last().is_some_and(|top| top.1.is_some()) {
                    self.merge_branch();
                }
                if let Some(top) = self.cpp.last_mut() {
                    if top.1.is_none() {
                        top.1 = Some(self.stack.clone());
                    }
                    self.stack = top.0.clone();
                }
            }
            Cpp::Endif => {
                if self.cpp.last().is_some_and(|top| top.1.is_some()) {
                    self.merge_branch();
                }
                if let Some((_, first, _, _)) = self.cpp.pop() {
                    if let Some(first) = first {
                        // The structure after the conditional is the first branch's.
                        self.stack = first;
                    }
                }
            }
            Cpp::Include(path) => {
                let line = line_of(&self.line_starts, at);
                let unit = self.enclosing_unit();
                self.model.includes.push(Include { unit, path, line, cpp: true });
                if let Some(u) = self.scope_mut() {
                    u.includes += 1;
                }
            }
            Cpp::Other => {}
        }
    }

    /// `[prefix…] kind name`: the unit kind and the index of its name token.
    /// A later branch left open units the first branch also opened at the same depth (an
    /// alternative header of the same unit): they are that unit.
    fn merge_branch(&mut self) {
        let Some((_, Some(first), _, units_at_if)) = self.cpp.last() else { return };
        let mut pairs = Vec::new();
        for (p, frame) in self.stack.iter().enumerate() {
            if let (Frame::Unit { unit, .. }, Some(Frame::Unit { unit: target, .. })) = (frame, first.get(p)) {
                if *unit < SHADOW && *target < SHADOW && *unit >= *units_at_if && unit != target {
                    let (u, t) = (&self.model.units[*unit], &self.model.units[*target]);
                    if u.kind == t.kind && u.lc == t.lc {
                        pairs.push((*unit, *target));
                    }
                }
            }
        }
        self.merged.extend(pairs);
    }

    fn header(&self, t: &[Token]) -> Option<(&'static str, usize)> {
        match name(t.first()) {
            Some("program") => return (t.len() == 2 && name(t.get(1)).is_some()).then_some(("program", 1)),
            Some("module") if t.len() == 2 && name(t.get(1)).is_some_and(|n| n != "procedure") => return Some(("module", 1)),
            Some("module") if name(t.get(1)) == Some("procedure") => {
                let j = if op(t.get(2), "::") { 3 } else { 2 };
                return (name(t.get(j)).is_some() && t.len() == j + 1).then_some(("procedure", j));
            }
            Some("submodule") if op(t.get(1), "(") => {
                let j = skip_group(t, 1);
                return (name(t.get(j)).is_some() && t.len() == j + 1).then_some(("submodule", j));
            }
            Some("blockdata") => return (t.len() <= 2).then_some(("blockdata", 1)),
            Some("block") if name(t.get(1)) == Some("data") => return (t.len() <= 3).then_some(("blockdata", 2)),
            _ => {}
        }
        // A CPP/template macro as the function type (`KPP_REAL FUNCTION f(x)`).
        if name(t.first()).is_some_and(|n| !TYPE_WORDS.contains(&n) && !PREFIX_WORDS.contains(&n) && !["double", "type", "class", "subroutine", "function", "end"].contains(&n))
            && name(t.get(1)) == Some("function")
            && name(t.get(2)).is_some()
            && (t.len() == 3 || op(t.get(3), "("))
        {
            return Some(("function", 2));
        }
        let mut i = 0;
        let mut typed = false;
        loop {
            match name(t.get(i)) {
                Some(p) if PREFIX_WORDS.contains(&p) => i += 1,
                Some(ty) if !typed && (TYPE_WORDS.contains(&ty) || ty == "double" || ((ty == "type" || ty == "class") && op(t.get(i + 1), "("))) => {
                    typed = true;
                    i += 1;
                    if ty == "double" {
                        if !matches!(name(t.get(i)), Some("precision" | "complex")) {
                            return None;
                        }
                        i += 1;
                    }
                    if op(t.get(i), "(") {
                        i = skip_group(t, i);
                    } else if op(t.get(i), "*") {
                        i += 1;
                        i = if op(t.get(i), "(") { skip_group(t, i) } else { i + 1 };
                    }
                }
                Some("subroutine") if !typed => return name(t.get(i + 1)).map(|_| ("subroutine", i + 1)),
                Some("function") => return name(t.get(i + 1)).map(|_| ("function", i + 1)),
                _ => return None,
            }
        }
    }

    fn open_unit(&mut self, kind: &'static str, t: &[Token], name_at: usize, stmt: &Stmt) {
        // An implicit main program cannot hold a unit without CONTAINS: it was a fragment.
        if let Some(Frame::Unit { unit, contains: false }) = self.stack.last() {
            if *unit < SHADOW && self.model.units[*unit].implicit {
                self.model.units[*unit].fragment = true;
                self.stack.pop();
            }
        }
        let nm = match t.get(name_at) {
            Some(tok) => stmt.text[tok.start..tok.end].to_string(),
            None => String::new(),
        };
        let lc = nm.to_ascii_lowercase();
        let line = self.line(&stmt.offs, 0);
        let mut unit = Unit {
            kind,
            name: if nm.is_empty() { "_BLOCK_DATA_".to_string() } else { nm },
            lc: if lc.is_empty() { "_block_data_".to_string() } else { lc },
            line_start: line,
            line_end: line,
            signature: stmt.text.split_whitespace().collect::<Vec<_>>().join(" "),
            ..Default::default()
        };
        if matches!(kind, "subroutine" | "function") && op(t.get(name_at + 1), "(") {
            let end = skip_group(t, name_at + 1);
            for part in split_top(inner(t, name_at + 1)) {
                if let Some(a) = name(part.first()) {
                    unit.args.push(a.to_string());
                }
            }
            let mut k = end;
            while k < t.len() {
                if name(t.get(k)) == Some("result") && op(t.get(k + 1), "(") {
                    unit.result = name(t.get(k + 2)).map(str::to_string);
                }
                k += 1;
            }
        }
        // Interface bodies declare (external or dummy) procedures of the enclosing scope.
        if self.in_interface() {
            let abstract_ = self.stack.iter().rev().find_map(|f| match f {
                Frame::Interface { abstract_, .. } => Some(*abstract_),
                _ => None,
            });
            let lc = unit.lc.clone();
            if let Some(Frame::Interface { key: Some(key), .. }) = self.stack.last().cloned() {
                if let Some(scope) = self.scope_mut() {
                    scope.specifics.entry(key).or_default().push("?".to_string());
                }
            }
            if let (Some(false), Some(scope)) = (abstract_, self.scope_mut()) {
                scope.externals.insert(lc);
            }
            // a body directly in the interface block of a unit (not the interface of a dummy procedure
            // declared inside another body) declares a procedure.
            let nested = self.current_unit().is_some_and(|u| u >= SHADOW);
            if !nested && matches!(kind, "function" | "subroutine") {
                self.bodies.insert(self.shadow.len(), self.model.interface_bodies.len());
                self.model.interface_bodies.push(InterfaceBody {
                    host: self.real_unit(),
                    kind,
                    name: unit.name.clone(),
                    lc: unit.lc.clone(),
                    interface: if abstract_ == Some(true) { "abstract" } else { "interface" },
                    line_start: unit.line_start,
                    line_end: unit.line_start,
                    signature: unit.signature.clone(),
                });
            }
            self.shadow.push(unit);
            let id = SHADOW + self.shadow.len() - 1;
            self.stack.push(Frame::Unit { unit: id, contains: false });
            return;
        }
        unit.parent = self.real_unit();
        self.model.units.push(unit);
        let id = self.model.units.len() - 1;
        self.stack.push(Frame::Unit { unit: id, contains: false });
    }

    fn close_unit(&mut self, kind: Option<&str>, stmt: &Stmt) {
        let line = self.line(&stmt.offs, stmt.offs.len().saturating_sub(1));
        // Pop to the innermost unit (of the given kind when named).
        let position = self.stack.iter().rposition(|f| match f {
            Frame::Unit { unit, .. } => {
                let k = if *unit >= SHADOW { self.shadow[*unit - SHADOW].kind } else { self.model.units[*unit].kind };
                kind.is_none_or(|kind| kind == k)
            }
            _ => false,
        });
        let Some(position) = position else { return };
        for frame in self.stack.drain(position..) {
            if let Frame::Unit { unit, .. } = frame {
                if let Some(&body) = unit.checked_sub(SHADOW).and_then(|i| self.bodies.get(&i)) {
                    self.model.interface_bodies[body].line_end = line;
                }
                if unit < SHADOW {
                    let u = &mut self.model.units[unit];
                    u.line_end = line;
                    u.closed = true;
                }
            }
        }
    }

    fn declare(&mut self, t: &[Token], stmt: &Stmt) {
        // Type declaration: type-spec [, attrs] [::] entities.
        let w = words(t);
        let mut i = 0;
        if w.first().map(String::as_str) == Some("double") {
            i = if matches!(name(t.first()), Some("doubleprecision" | "doublecomplex")) { 1 } else { 2 };
        } else {
            i += 1;
        }
        let procedure = name(t.first()) == Some("procedure");
        let derived = matches!(name(t.first()), Some("type" | "class")).then(|| name(inner(t, i).first())).flatten().map(str::to_string);
        if op(t.get(i), "(") {
            i = skip_group(t, i);
        } else if op(t.get(i), "*") {
            i += 1;
            i = if op(t.get(i), "(") { skip_group(t, i) } else { i + 1 };
        }
        // `integer`, `real(8)`
        let written = (derived.is_none() && !procedure).then(|| {
            let first = name(t.first()).unwrap_or("");
            let base = if first.starts_with("double") { "double" } else { first };
            let kind: String = t[1.min(i)..i.min(t.len())].iter().map(|x| stmt.text[x.start..x.end].to_ascii_lowercase()).collect();
            let kind = kind.trim_start_matches('*').trim_matches(['(', ')']).trim_start_matches("kind=").to_owned();
            if base == "double" || base == "character" || kind.is_empty() { base.to_owned() } else { format!("{base}({kind})") }
        });
        let polymorphic = name(t.first()) == Some("class");
        let mut attrs: Vec<String> = Vec::new();
        let mut dimension = false;
        let rest = &t[i.min(t.len())..];
        let (entities, attr_part): (&[Token], &[Token]) = match top_level(rest, |x| matches!(x, Tok::Op(o) if o == "::")).first() {
            Some(&k) => (&rest[k + 1..], &rest[..k]),
            None => (if op(rest.first(), ",") { &rest[1..] } else { rest }, &[]),
        };
        for part in split_top(attr_part) {
            if let Some(a) = name(part.first()) {
                if a == "dimension" || a == "codimension" {
                    dimension = true;
                }
                attrs.push(a.to_string());
            }
        }
        let has = |a: &str| attrs.iter().any(|x| x == a);
        let _ = stmt;
        for e in split_top(entities) {
            let Some(n) = name(e.first()) else { continue };
            let n = n.to_string();
            let array = dimension || op(e.get(1), "(");
            let Some(scope) = self.scope_mut() else { continue };
            if procedure {
                if has("pointer") {
                    scope.proc_pointers.insert(n.clone());
                    if op(e.get(1), "=>") && name(e.get(2)) != Some("null") {
                        scope.pointer_targets.entry(n.clone()).or_default().push(String::new());
                    }
                } else {
                    scope.externals.insert(n.clone());
                }
            } else if has("external") {
                scope.externals.insert(n.clone());
            } else if has("intrinsic") {
                scope.intrinsics.insert(n.clone());
            } else if let (true, Some(d)) = (scope.exec_started || scope.typed.contains_key(&n), &derived) {
                // declared twice (preprocessor branches, a BLOCK): no provable type
                scope.typed.insert(n.clone(), d.clone());
                scope.retyped.insert(n.clone());
                scope.scalars.insert(n.clone());
            } else if array {
                scope.arrays.insert(n.clone());
            } else {
                scope.scalars.insert(n.clone());
            }
            if has("optional") {
                scope.optionals.insert(n.clone());
            }
            if polymorphic {
                scope.polymorphic.insert(n.clone());
            }
            if let Some(ty) = written.as_ref().filter(|_| !array) {
                // declared twice: no provable type
                let twice = scope.intrinsic_types.contains_key(&n);
                scope.intrinsic_types.insert(n.clone(), if twice { String::new() } else { ty.clone() });
            }
            if let Some(d) = derived.as_ref().filter(|_| !procedure) {
                scope.typed.entry(n.clone()).or_insert_with(|| d.clone());
            }
            if has("public") {
                scope.publics.insert(n.clone());
            }
            if has("private") {
                scope.privates.insert(n);
            }
        }
    }

    fn name_list(t: &[Token]) -> Vec<String> {
        let t = match top_level(t, |x| matches!(x, Tok::Op(o) if o == "::")).first() {
            Some(&k) => &t[k + 1..],
            None => t,
        };
        split_top(t).iter().filter_map(|p| name(p.first()).map(str::to_string)).collect()
    }

    fn statement(&mut self, stmt: &Stmt) {
        let all = tokenize(&stmt.text);
        let mut t: &[Token] = &all;
        if matches!(t.first().map(|x| &x.tok), Some(Tok::Num)) {
            t = &t[1..];
        }
        // Construct name `outer: do …`.
        if name(t.first()).is_some() && op(t.get(1), ":") {
            t = &t[2..];
        }
        if t.is_empty() {
            return;
        }
        // Inside a derived-type definition only its END and its procedures and components matter.
        if let Some(Frame::Type(index)) = self.stack.last() {
            let index = *index;
            let w = words(t);
            if w.first().map(String::as_str) == Some("end") && w.get(1).map(String::as_str) == Some("type") {
                if let Some(i) = index {
                    self.model.derived_types[i].line_end = self.line(&stmt.offs, 0);
                }
                self.stack.pop();
            } else if let Some(i) = index {
                type_part(&mut self.model.derived_types[i], t, &w);
            }
            return;
        }
        // INCLUDE line.
        if name(t.first()) == Some("include") && matches!(t.get(1).map(|x| &x.tok), Some(Tok::Str)) && t.len() == 2 {
            let raw = stmt.text[t[1].start..t[1].end].trim_matches(['\'', '"']);
            let line = self.line(&stmt.offs, t[0].start);
            let unit = self.enclosing_unit();
            self.model.includes.push(Include { unit, path: raw.to_string(), line, cpp: false });
            if let Some(u) = self.scope_mut() {
                u.includes += 1;
            }
            return;
        }
        let assign = assignment(t);
        if assign.is_none() {
            if let Some((kind, at)) = self.header(t) {
                if kind == "procedure" && !matches!(self.stack.last(), Some(Frame::Unit { contains: true, .. })) {
                    self.specific_names(t);
                    return; // `module procedure` names in a generic interface
                }
                self.open_unit(kind, t, at, stmt);
                return;
            }
        }
        // Statements outside any unit start an implicit main program.
        if self.current_unit().is_none() && words(t).first().map(String::as_str) != Some("end") {
            let line = self.line(&stmt.offs, 0);
            self.model.units.push(Unit {
                kind: "program",
                name: "main".into(),
                lc: "main".into(),
                line_start: line,
                line_end: line,
                implicit: true,
                ..Default::default()
            });
            let id = self.model.units.len() - 1;
            self.stack.push(Frame::Unit { unit: id, contains: false });
        }
        if let Some(u) = self.real_unit() {
            *self.statements_in.entry(u).or_default() += 1;
        }
        if assign.is_none() && self.structure(t, stmt) {
            return;
        }
        // Interface bodies only declare.
        if self.current_unit().is_some_and(|u| u >= SHADOW) {
            if assign.is_none() {
                self.specification(t, stmt);
            }
            return;
        }
        if let Some(k) = assign {
            self.assignment_statement(t, k, stmt);
            return;
        }
        if self.specification(t, stmt) {
            return;
        }
        self.executable(t, stmt);
    }

    /// `[module] procedure a, b` of a generic interface block.
    fn specific_names(&mut self, t: &[Token]) {
        if let Some(Frame::Interface { key: Some(key), .. }) = self.stack.last().cloned() {
            let list = Self::name_list(&t[if name(t.first()) == Some("module") { 2 } else { 1 }.min(t.len())..]);
            if let Some(scope) = self.scope_mut() {
                scope.specifics.entry(key).or_default().extend(list);
            }
        }
    }

    /// Unit headers, END, CONTAINS, INTERFACE, TYPE, USE. True when handled.
    fn structure(&mut self, t: &[Token], stmt: &Stmt) -> bool {
        let w = words(t);
        let w0 = w.first().map(String::as_str).unwrap_or("");
        let w1 = w.get(1).map(String::as_str);
        if w0 == "end" {
            let kind = match w1 {
                None => None,
                Some("subroutine") => Some("subroutine"),
                Some("function") => Some("function"),
                Some("program") => Some("program"),
                Some("module") => Some("module"),
                Some("submodule") => Some("submodule"),
                Some("procedure") => Some("procedure"),
                Some("block") if w.get(2).map(String::as_str) == Some("data") => Some("blockdata"),
                Some("interface") => {
                    if let Some(p) = self.stack.iter().rposition(|f| matches!(f, Frame::Interface { .. })) {
                        if let Frame::Interface { generic: Some(g), .. } = self.stack[p] {
                            self.model.generic_interfaces[g].line_end = self.line(&stmt.offs, 0);
                        }
                        self.stack.truncate(p);
                    }
                    return true;
                }
                Some("block" | "associate" | "select" | "critical" | "team") => {
                    if let Some(p) = self.stack.iter().rposition(|f| matches!(f, Frame::Construct)) {
                        if p == self.stack.len() - 1 {
                            self.stack.pop();
                        }
                    }
                    return true;
                }
                _ => return true, // END DO / IF / WHERE / … (and ENDFILE handled as I/O below? no: `endfile` is one token)
            };
            if kind.is_none() && t.len() > 1 {
                return false;
            }
            self.close_unit(kind, stmt);
            return true;
        }
        if w0 == "contains" && t.len() == 1 {
            if let Some(Frame::Unit { contains, .. }) = self.stack.last_mut() {
                *contains = true;
            }
            return true;
        }
        if (w0 == "interface") || (w0 == "abstract" && w1 == Some("interface")) {
            let generic = if w0 == "interface" { name(t.get(1)).map(str::to_string) } else { None };
            let generic = generic.filter(|g| !matches!(g.as_str(), "operator" | "assignment" | "read" | "write"));
            if let (Some(g), Some(scope)) = (generic.clone(), self.scope_mut()) {
                scope.generics.insert(g);
            }
            // a named generic interface of a unit (not inside an interface body).
            let mut index = None;
            if let Some(g) = generic.filter(|_| !self.current_unit().is_some_and(|u| u >= SHADOW)) {
                let line = self.line(&stmt.offs, 0);
                let written = t.get(1).map(|tok| stmt.text[tok.start..tok.end].to_string()).unwrap_or_else(|| g.clone());
                index = Some(self.model.generic_interfaces.len());
                self.model.generic_interfaces.push(GenericInterface { host: self.real_unit(), name: written, lc: g, line_start: line, line_end: line });
            }
            let key = match (name(t.get(1)), t.get(3).map(|x| &x.tok)) {
                _ if w0 == "abstract" => None,
                (Some("operator"), Some(Tok::Op(o))) if op(t.get(2), "(") => Some(format!("operator({o})")),
                (Some("operator" | "assignment" | "read" | "write"), _) if op(t.get(2), "(") => None,
                (n, _) => n.map(str::to_string),
            };
            self.stack.push(Frame::Interface { abstract_: w0 == "abstract", generic: index, key });
            return true;
        }
        if self.in_interface() && !matches!(self.stack.last(), Some(Frame::Unit { .. })) {
            // `module procedure a, b` / `procedure [::] a, b` in a generic interface.
            if w0 == "module" || w0 == "procedure" {
                self.specific_names(t);
                return true;
            }
        }
        // Derived-type definition (not `type(t) :: x`, not `type is (…)`).
        if w0 == "type" && !op(t.get(1), "(") && !(name(t.get(1)) == Some("is") && op(t.get(2), "(")) {
            let type_name = match top_level(t, |x| matches!(x, Tok::Op(o) if o == "::")).first() {
                Some(&k) => name(t.get(k + 1)),
                None => name(t.get(1)),
            };
            let written = match top_level(t, |x| matches!(x, Tok::Op(o) if o == "::")).first() {
                Some(&k) => t.get(k + 1),
                None => t.get(1),
            }
            .map(|tok| stmt.text[tok.start..tok.end].to_string());
            // `type, public :: t` / `type, private :: t` set the accessibility of the name.
            let attributes_end = top_level(t, |x| matches!(x, Tok::Op(o) if o == "::")).first().copied().unwrap_or(0);
            let access = (0..attributes_end).find_map(|k| name(t.get(k)).filter(|n| matches!(*n, "public" | "private")));
            if let (Some(n), Some(scope)) = (type_name.map(str::to_string), self.scope_mut()) {
                match access {
                    Some("public") => {
                        scope.publics.insert(n.clone());
                    }
                    Some(_) => {
                        scope.privates.insert(n.clone());
                    }
                    None => {}
                }
                scope.types.insert(n);
            }
            // the definition, its `extends(base)` and `abstract` attributes.
            let mut index = None;
            if let (Some(lc), Some(written)) = (type_name.map(str::to_string), written) {
                if !self.current_unit().is_some_and(|u| u >= SHADOW) {
                    let attributes_end = top_level(t, |x| matches!(x, Tok::Op(o) if o == "::")).first().copied().unwrap_or(0);
                    let mut extends = None;
                    let mut abstract_ = false;
                    for k in 0..attributes_end {
                        if name(t.get(k)) == Some("extends") && op(t.get(k + 1), "(") {
                            extends = name(t.get(k + 2)).map(str::to_string);
                        }
                        abstract_ |= name(t.get(k)) == Some("abstract");
                    }
                    let line = self.line(&stmt.offs, 0);
                    index = Some(self.model.derived_types.len());
                    self.model.derived_types.push(DerivedType {
                        host: self.real_unit(),
                        name: written,
                        lc,
                        extends,
                        abstract_,
                        line_start: line,
                        line_end: line,
                        signature: stmt.text.trim().to_string(),
                        base: None,
                        procedures: Vec::new(),
                        generics: Vec::new(),
                        components: Vec::new(),
                        component_types: Vec::new(),
                        contains: false,
                    });
                }
            }
            self.stack.push(Frame::Type(index));
            return true;
        }
        if w0 == "use" {
            let mut i = 1;
            if op(t.get(i), ",") {
                i += 2;
            }
            if op(t.get(i), "::") {
                i += 1;
            }
            let Some(module) = name(t.get(i)) else { return true };
            let mut u = Use { module: module.to_string(), line: self.line(&stmt.offs, 0), ..Default::default() };
            let rest = &t[(i + 1).min(t.len())..];
            let rest = if op(rest.first(), ",") { &rest[1..] } else { rest };
            let (list, only) = if name(rest.first()) == Some("only") && op(rest.get(1), ":") { (&rest[2..], true) } else { (rest, false) };
            let mut names = Vec::new();
            for part in split_top(list) {
                match (name(part.first()), op(part.get(1), "=>"), name(part.get(2))) {
                    (Some(l), true, Some(r)) => u.renames.push((l.to_string(), r.to_string())),
                    (Some(n), false, _) if part.len() == 1 || n == "operator" => names.push(n.to_string()),
                    _ => {}
                }
            }
            if only {
                names.extend(u.renames.iter().map(|(l, _)| l.clone()));
                u.only = Some(names);
            }
            if let Some(scope) = self.scope_mut() {
                scope.uses.push(u);
            }
            return true;
        }
        false
    }

    /// Specification statements. True when handled.
    fn specification(&mut self, t: &[Token], stmt: &Stmt) -> bool {
        let w = words(t);
        let w0 = w.first().map(String::as_str).unwrap_or("");
        let is_type = TYPE_WORDS.contains(&w0) || (w0 == "double" && matches!(w.get(1).map(String::as_str), Some("precision" | "complex")))
            || (matches!(w0, "type" | "class" | "procedure") && op(t.get(1), "("));
        if is_type {
            // `real function f` is a header (handled), `real*8 x(10)` a declaration.
            self.declare(t, stmt);
            return true;
        }
        let names = || Self::name_list(&t[1..]);
        match w0 {
            "implicit" | "save" | "data" | "format" | "optional" | "intent" | "value" | "volatile" | "asynchronous" | "protected"
            | "contiguous" | "bind" | "namelist" | "enum" | "enumerator" | "import" | "sequence" | "equivalence" => {
                if w0 == "format" {
                    return true;
                }
                if w0 == "equivalence" {
                    return true;
                }
                if w0 == "enumerator" {
                    let n = names();
                    if let Some(scope) = self.scope_mut() {
                        scope.scalars.extend(n);
                    }
                }
                true
            }
            "dimension" | "codimension" | "allocatable" | "pointer" | "target" => {
                let rest = match top_level(&t[1..], |x| matches!(x, Tok::Op(o) if o == "::")).first() {
                    Some(&k) => &t[k + 2..],
                    None => &t[1..],
                };
                let mut arrays = Vec::new();
                for part in split_top(rest) {
                    if op(part.first(), "(") {
                        // Cray pointer `pointer (p, x)`: x is data.
                        let inner = inner(part, 0);
                        arrays.extend(split_top(inner).iter().filter_map(|p| name(p.first()).map(str::to_string)));
                    } else if let Some(n) = name(part.first()) {
                        if w0 == "dimension" || op(part.get(1), "(") {
                            arrays.push(n.to_string());
                        } else {
                            // `pointer :: p` / `allocatable :: a` declare data too.
                            arrays.push(n.to_string());
                        }
                    }
                }
                if let Some(scope) = self.scope_mut() {
                    scope.arrays.extend(arrays);
                }
                true
            }
            "common" => {
                let mut arrays = Vec::new();
                for part in split_top(&t[1..]) {
                    let mut p = part;
                    while op(p.first(), "/") || op(p.first(), "//") {
                        // `/blk/` prefix
                        let close = p.iter().skip(1).position(|x| op(Some(x), "/")).map(|k| k + 2).unwrap_or(1);
                        p = if op(p.first(), "//") { &p[1..] } else { &p[close.min(p.len())..] };
                    }
                    if let Some(n) = name(p.first()) {
                        arrays.push(n.to_string());
                    }
                }
                if let Some(scope) = self.scope_mut() {
                    scope.arrays.extend(arrays);
                }
                true
            }
            "parameter" => {
                if op(t.get(1), "(") {
                    let inner = inner(t, 1);
                    let n: Vec<String> = split_top(inner).iter().filter_map(|p| name(p.first()).map(str::to_string)).collect();
                    if let Some(scope) = self.scope_mut() {
                        scope.scalars.extend(n);
                    }
                }
                true
            }
            "external" => {
                let n = names();
                if let Some(scope) = self.scope_mut() {
                    scope.externals.extend(n);
                }
                true
            }
            "intrinsic" => {
                let n = names();
                if let Some(scope) = self.scope_mut() {
                    scope.intrinsics.extend(n);
                }
                true
            }
            "public" | "private" => {
                // `OPERATOR(+)` / `ASSIGNMENT(=)` generic specs are not names.
                let rest = match top_level(&t[1..], |x| matches!(x, Tok::Op(o) if o == "::")).first() {
                    Some(&k) => &t[k + 2..],
                    None => &t[1..],
                };
                let n: Vec<String> = split_top(rest).iter().filter(|p| p.len() == 1).filter_map(|p| name(p.first()).map(str::to_string)).collect();
                let bare = t.len() == 1;
                if let Some(scope) = self.scope_mut() {
                    if bare {
                        scope.default_private = w0 == "private";
                    } else if w0 == "public" {
                        scope.publics.extend(n);
                    } else {
                        scope.privates.extend(n);
                    }
                }
                true
            }
            "entry" => {
                if let (Some(n), Some(scope)) = (name(t.get(1)).map(str::to_string), self.scope_mut()) {
                    scope.entries.push(n);
                }
                true
            }
            "module" | "procedure" | "generic" | "final" => true,
            _ => false,
        }
    }

    fn assignment_statement(&mut self, t: &[Token], k: usize, stmt: &Stmt) {
        let Some(unit) = self.real_unit() else { return };
        let lhs = name(t.first()).unwrap_or("").to_string();
        let u = &self.model.units[unit];
        let pointer = op(t.get(k), "=>");
        // `f(x) = …` before the first executable statement, f not data: statement function.
        if !pointer && !u.exec_started && op(t.get(1), "(") && skip_group(t, 1) == k && !self.is_data(unit, &lhs) {
            self.model.units[unit].stmt_functions.insert(lhs.clone());
        } else {
            self.model.units[unit].exec_started = true;
        }
        // Subscripts of the assigned designator and the whole RHS are expressions.
        self.expression(&t[1..k], unit, stmt);
        if pointer {
            self.pointer_assignment(t, k, unit, stmt);
        }
        self.expression(&t[k + 1..], unit, stmt);
    }

    /// `p => f`
    fn pointer_assignment(&mut self, t: &[Token], k: usize, unit: usize, stmt: &Stmt) {
        if let ([pointer], false) = (&t[..k], name(t.get(k + 1)) == Some("null")) {
            let target = if let [one] = &t[k + 1..] { name(Some(one)).unwrap_or("").to_owned() } else { String::new() };
            let pointer = name(Some(pointer)).unwrap_or("").to_owned();
            self.pointer_value(unit, &pointer, target);
        }
        self.procedure_name(unit, &t[k + 1..], stmt);
    }

    /// a value given to a procedure pointer of this unit or of a host.
    fn pointer_value(&mut self, unit: usize, pointer: &str, target: String) {
        let mut scope = Some(unit);
        while let Some(s) = scope {
            let u = &mut self.model.units[s];
            if u.proc_pointers.contains(pointer) {
                u.pointer_targets.entry(pointer.to_owned()).or_default().push(if s == unit { target } else { String::new() });
                return;
            }
            scope = u.parent;
        }
    }

    /// a name alone, given to a procedure pointer or as an argument, that names no data here.
    fn procedure_name(&mut self, unit: usize, t: &[Token], stmt: &Stmt) {
        let [one] = t else { return };
        let Some(n) = name(Some(one)).map(str::to_string) else { return };
        self.pointer_value(unit, &n, String::new());
        let mut scope = Some(unit);
        while let Some(s) = scope {
            let u = &self.model.units[s];
            if u.scalars.contains(&n) || u.typed.contains_key(&n) || u.args.contains(&n) {
                return;
            }
            scope = u.parent;
        }
        if !self.is_data(unit, &n) {
            self.site(unit, "value", &n, one, stmt);
        }
    }

    fn executable(&mut self, t: &[Token], stmt: &Stmt) {
        let Some(unit) = self.real_unit() else { return };
        self.model.units[unit].exec_started = true;
        let w = words(t);
        let w0 = w.first().map(String::as_str).unwrap_or("");
        match w0 {
            "call" => {
                // CALL name [(args)]; `call a%b(…)` / `call a(i)%b(…)` (type-bound or
                // component) is not a site: only the subscripts and arguments are expressions.
                let head_end = if op(t.get(2), "(") { skip_group(t, 2) } else { 2 };
                if let Some(n) = name(t.get(1)) {
                    if !op(t.get(head_end), "%") {
                        let n = n.to_string();
                        self.site(unit, "call", &n, &t[1], stmt);
                        self.site_args(unit, if head_end > 2 { inner(t, 2) } else { &[] }, stmt);
                    } else {
                        self.member(unit, "call", t, 1, stmt);
                    }
                }
                self.expression(&t[2.min(t.len())..], unit, stmt);
            }
            "if" | "elseif" if op(t.get(1), "(") => {
                let end = skip_group(t, 1);
                self.expression(inner(t, 1), unit, stmt);
                let rest = &t[end.min(t.len())..];
                if !rest.is_empty() && name(rest.first()) != Some("then") && !matches!(rest.first().map(|x| &x.tok), Some(Tok::Num)) {
                    self.action(rest, unit, stmt);
                }
            }
            "else" if name(t.get(1)) == Some("if") && op(t.get(2), "(") => {
                self.expression(inner(t, 2), unit, stmt);
            }
            "where" | "forall" if op(t.get(1), "(") => {
                let end = skip_group(t, 1);
                self.expression(inner(t, 1), unit, stmt);
                let rest = &t[end.min(t.len())..];
                if !rest.is_empty() {
                    self.action(rest, unit, stmt);
                }
            }
            "format" => {}
            "allocate" | "deallocate" if op(t.get(1), "(") => {
                // Allocation objects are variables; their bounds and the keyword
                // arguments (`stat=`, `source=`) are expressions.
                let mut list = inner(t, 1);
                if let Some(&k) = top_level(list, |x| matches!(x, Tok::Op(o) if o == "::")).first() {
                    // The type-spec's own parameters are expressions (`CHARACTER(LEN_TRIM(s))`).
                    self.expression(&list[..k + 1], unit, stmt);
                    list = &list[k + 1..];
                }
                for part in split_top(list) {
                    if name(part.first()).is_some() && !op(part.get(1), "=") {
                        self.expression(&part[1..], unit, stmt);
                    } else {
                        self.expression(part, unit, stmt);
                    }
                }
            }
            "block" | "associate" | "critical" => {
                if w0 == "associate" && op(t.get(1), "(") {
                    let mut names = Vec::new();
                    for part in split_top(inner(t, 1)) {
                        if let Some(n) = name(part.first()) {
                            names.push(n.to_string());
                        }
                        if op(part.get(1), "=>") {
                            self.expression(&part[2..], unit, stmt);
                        }
                    }
                    self.model.units[unit].retyped.extend(names.iter().cloned());
                    self.model.units[unit].arrays.extend(names);
                }
                self.stack.push(Frame::Construct);
            }
            "select" if name(t.get(1)).is_some_and(|n| n == "type" || n == "rank") || matches!(name(t.first()), Some("selecttype" | "selectrank")) => {
                // `select type (a => expr)`: the associate name is data.
                if let Some(p) = t.iter().position(|x| op(Some(x), "(")) {
                    let inner = inner(t, p);
                    // the guards give the selector another type
                    if let Some(n) = name(inner.first()) {
                        self.model.units[unit].retyped.insert(n.to_string());
                    }
                    if op(inner.get(1), "=>") {
                        if let Some(n) = name(inner.first()) {
                            self.model.units[unit].arrays.insert(n.to_string());
                        }
                        self.expression(&inner[2..], unit, stmt);
                    } else {
                        self.expression(inner, unit, stmt);
                    }
                }
                self.stack.push(Frame::Construct);
            }
            "type" | "class" | "typeis" | "classis"
                if (name(t.get(1)) == Some("is") || matches!(w0, "typeis" | "classis")) && t.iter().any(|x| op(Some(x), "(")) =>
            {
                // `type is (real(sp))` / `class is (t)`: the guard's type name is not a
                // reference; its type parameters (`kind=`, `len=`) are expressions.
                if let Some(p) = t.iter().position(|x| op(Some(x), "(")) {
                    let spec = inner(t, p);
                    self.expression(&spec[1.min(spec.len())..], unit, stmt);
                }
            }
            _ => {
                // Any other executable statement: the leading keyword(s) are not names.
                let skip = if matches!(w0, "select" | "else" | "do" | "go" | "error" | "type" | "class" | "case" | "sync" | "change" | "rank" | "form" | "event") { 2 } else { 1 };
                let skip = skip.min(t.len());
                let skip = if name(t.first()).is_some_and(|n| n.len() > w0.len()) { 1 } else { skip };
                if w0 == "select" || name(t.first()) == Some("selectcase") {
                    self.stack.push(Frame::Construct);
                }
                self.expression(&t[skip..], unit, stmt);
            }
        }
    }

    fn action(&mut self, t: &[Token], unit: usize, stmt: &Stmt) {
        if let Some(k) = assignment(t) {
            self.expression(&t[1..k], unit, stmt);
            if op(t.get(k), "=>") {
                self.pointer_assignment(t, k, unit, stmt);
            }
            self.expression(&t[k + 1..], unit, stmt);
        } else {
            self.executable(t, stmt);
        }
    }

    /// Function-reference candidates: `name(` not after `%`, not a keyword argument, with no
    /// top-level `:` in the parentheses (substring / section).
    fn expression(&mut self, t: &[Token], unit: usize, stmt: &Stmt) {
        let mut i = 0;
        while i < t.len() {
            if let Some(n) = name(t.get(i)) {
                let after_percent = i > 0 && op(t.get(i - 1), "%");
                if !after_percent {
                    self.member(unit, "function", t, i, stmt);
                }
                if op(t.get(i + 1), "(") && !after_percent {
                    let end = skip_group(t, i + 1);
                    let inner = inner(t, i + 1);
                    // A function result is never followed by `%` or `::` (type-spec).
                    let colon = !top_level(inner, |x| matches!(x, Tok::Op(o) if o == ":")).is_empty()
                        || op(t.get(end), "::")
                        || op(t.get(end), "%");
                    let n = n.to_string();
                    if !colon && (!self.is_data(unit, &n) || self.model.units[unit].proc_pointers.contains(&n)) {
                        self.site(unit, "function", &n, &t[i], stmt);
                        self.site_args(unit, inner, stmt);
                    }
                }
            }
            // `p .add. q`, and `p + q` with p and q of a derived type
            if let (Some(Tok::Op(o)), true) = (t.get(i).map(|x| &x.tok), i > 0) {
                let defined = o.len() > 2 && o.starts_with('.') && !DOT_OPS.contains(&o.trim_matches('.'));
                let (left, right) = (self.operand(unit, t, i, false, stmt), self.operand(unit, t, i, true, stmt));
                let symbol = matches!(o.as_str(), "+" | "-" | "*" | "/" | "**" | "//" | "==" | "/=" | "<" | "<=" | ">" | ">=") && left.contains(':') && right.contains(':');
                if defined || symbol {
                    let lc = format!("operator({o})");
                    let tok = Token { tok: Tok::Op(o.clone()), start: t[i].start, end: t[i].end };
                    self.site(unit, "operator", &lc, &tok, stmt);
                    if let Some(site) = self.model.sites.last_mut() {
                        site.args = vec![left, right];
                    }
                }
            }
            i += 1;
        }
    }

    /// The type of the operand next to an operator, when it is one name or literal.
    fn operand(&self, unit: usize, t: &[Token], at: usize, right: bool, stmt: &Stmt) -> String {
        let (k, next) = if right { (at + 1, t.get(at + 2)) } else { (at - 1, at.checked_sub(2).and_then(|b| t.get(b))) };
        let ends = match next.map(|x| &x.tok) {
            None => true,
            Some(Tok::Op(o)) => o != "%" && !(right && o == "("),
            _ => false,
        };
        t.get(k).filter(|_| ends).map_or(String::new(), |x| self.argument_type(unit, std::slice::from_ref(x), stmt))
    }

    fn site_args(&mut self, unit: usize, list: &[Token], stmt: &Stmt) {
        let of = self.model.sites.len();
        for a in split_top(list) {
            self.procedure_name(unit, if op(a.get(1), "=") { &a[2..] } else { a }, stmt);
        }
        let args = if list.is_empty() { Vec::new() } else { split_top(list).into_iter().map(|a| self.argument_type(unit, a, stmt)).collect() };
        if let Some(site) = of.checked_sub(1).and_then(|i| self.model.sites.get_mut(i)) {
            site.args = args;
        }
    }

    /// the written type of an argument: a literal or a declared scalar; `` when it is not known. A
    /// literal with a kind (`1_8`) ends with `?`.
    fn argument_type(&self, unit: usize, t: &[Token], stmt: &Stmt) -> String {
        let t = if t.len() == 2 && (op(t.first(), "-") || op(t.first(), "+")) { &t[1..] } else { t };
        let [one] = t else { return String::new() };
        let text = stmt.text[one.start..one.end].to_ascii_lowercase();
        let base = match &one.tok {
            Tok::Str => return "character".into(),
            Tok::Op(o) if o == ".true." || o == ".false." => return "logical".into(),
            Tok::Op(_) => return String::new(),
            Tok::Num => {
                let number = text.split('_').next().unwrap_or("");
                if number.contains('d') { "double" } else if number.contains(['.', 'e']) { "real" } else { "integer" }
            }
            Tok::Name(n) => {
                let mut scope = Some(unit);
                while let Some(s) = scope {
                    let u = &self.model.units[s];
                    if u.retyped.contains(n) || u.arrays.contains(n) {
                        return String::new();
                    }
                    if let Some(ty) = u.typed.get(n) {
                        return format!("{}:{ty}", if u.polymorphic.contains(n) { "class" } else { "type" });
                    }
                    if let Some(ty) = u.intrinsic_types.get(n) {
                        return ty.clone();
                    }
                    if u.scalars.contains(n) || u.externals.contains(n) || u.args.contains(n) || u.result.as_ref() == Some(n) {
                        return String::new();
                    }
                    scope = u.parent;
                }
                return String::new();
            }
        };
        if text.contains('_') { format!("{base}?") } else { base.into() }
    }

    /// the member reference that starts at token `at`: `x%a(i)%m(…)`; a function needs its `(`.
    fn member(&mut self, unit: usize, kind: &'static str, t: &[Token], at: usize, stmt: &Stmt) {
        let mut names = Vec::new();
        let mut last;
        let mut i = at;
        loop {
            let Some(n) = name(t.get(i)) else { return };
            names.push(n.to_string());
            last = i;
            i += 1;
            let after = if op(t.get(i), "(") { skip_group(t, i) } else { i };
            if !op(t.get(after), "%") {
                break;
            }
            i = after + 1;
        }
        if names.len() < 2 || kind == "function" && !op(t.get(last + 1), "(") {
            return;
        }
        let (start, end) = (stmt.offs[t[last].start], stmt.offs[t[last].end - 1] + 1);
        let line = line_of(&self.line_starts, start);
        self.model.member_refs.push(MemberRef { unit, kind, names, line, start, end, ty: None });
    }

    /// `n` names data visible in `unit`: arrays, statement functions, types, procedure
    /// pointers, associate names, here or in a host.
    fn is_data(&self, unit: usize, n: &str) -> bool {
        let mut scope = Some(unit);
        while let Some(s) = scope {
            let u = &self.model.units[s];
            if u.arrays.contains(n) || u.types.contains(n) || u.proc_pointers.contains(n) {
                return true;
            }
            if (u.kind == "function" && u.lc == n && u.result.is_none()) || u.result.as_deref() == Some(n) {
                return true; // a result variable
            }
            if u.scalars.contains(n) || u.externals.contains(n) || u.args.iter().any(|a| a == n) {
                return false;
            }
            scope = u.parent;
        }
        false
    }

    fn site(&mut self, unit: usize, kind: &'static str, lc: &str, tok: &Token, stmt: &Stmt) {
        let start = stmt.offs[tok.start];
        let end = stmt.offs[tok.end - 1] + 1;
        let written = stmt.text[tok.start..tok.end].to_string();
        let line = line_of(&self.line_starts, start);
        self.model.sites.push(Site { unit, kind, args: Vec::new(), name: written, lc: lc.to_string(), line, start, end, resolution: Err(Value::Null) });
    }
}

/// a statement of a derived-type definition.
fn type_part(d: &mut DerivedType, t: &[Token], w: &[String]) {
    let w0 = w.first().map(String::as_str).unwrap_or("");
    if w0 == "contains" && t.len() == 1 {
        d.contains = true;
        return;
    }
    let entities = match top_level(t, |x| matches!(x, Tok::Op(o) if o == "::")).first() {
        Some(&k) => &t[k + 1..],
        None if op(t.get(1), "(") => &t[skip_group(t, 1).min(t.len())..],
        None => &t[1.min(t.len())..],
    };
    let attributes = &t[..t.len() - entities.len()];
    if d.contains && w0 == "procedure" {
        let deferred = attributes.iter().any(|a| name(Some(a)) == Some("deferred"));
        for part in split_top(entities) {
            if let Some(n) = name(part.first()) {
                let target = if op(part.get(1), "=>") { name(part.get(2)) } else { Some(n) };
                d.procedures.push((n.to_string(), target.filter(|_| !deferred).map(str::to_string)));
            }
        }
    } else if d.contains && w0 == "generic" {
        if let (Some(n), Some(k)) = (name(entities.first()), top_level(entities, |x| matches!(x, Tok::Op(o) if o == "=>")).first()) {
            let specific = split_top(&entities[k + 1..]).iter().filter_map(|p| name(p.first()).map(str::to_string)).collect();
            d.generics.push((n.to_string(), specific));
        }
    } else if !d.contains && matches!(w0, "type" | "class") && op(t.get(1), "(") {
        if let Some(ty) = name(inner(t, 1).first()) {
            d.components.extend(split_top(entities).iter().filter_map(|p| Some((name(p.first())?.to_string(), ty.to_string()))));
        }
    }
}

const SHADOW: usize = 1 << 40;

/// the types of the dummy arguments of a procedure, `[…]` around an optional one.
pub fn dummies(u: &Unit) -> Vec<String> {
    u.args.iter().map(|a| {
        let ty = if u.arrays.contains(a) || u.externals.contains(a) {
            String::new()
        } else if let Some(ty) = u.typed.get(a) {
            format!("{}:{ty}", if u.polymorphic.contains(a) { "class" } else { "type" })
        } else {
            u.intrinsic_types.get(a).cloned().unwrap_or_default()
        };
        if u.optionals.contains(a) { format!("[{ty}]") } else { ty }
    }).collect()
}

/// the specific procedure a reference to a generic calls: the one whose dummy arguments have exactly
/// the written types of the arguments (Fortran allows one only), else, when the list is complete, the only one that can
/// take them.
pub fn select_specific(args: &[String], candidates: &[Vec<String>], complete: bool) -> Option<usize> {
    let accepts = |dummy: &str, arg: &str| -> Option<bool> {
        if dummy.is_empty() || arg.is_empty() {
            return None;
        }
        match (dummy.split_once(':'), arg.split_once(':')) {
            (Some((how, d)), Some((actual, a))) => match (how, actual) {
                (_, "type") | ("type", _) if d == a => Some(true),
                ("class", "class") if d == a => Some(true),
                ("type", "type") => Some(false),
                _ => None,
            },
            (None, None) => {
                let base = |t: &str| t.split(['(', '?']).next().unwrap_or("").to_owned();
                let (d, a) = (base(dummy), base(arg));
                if dummy == arg && !arg.ends_with('?') {
                    Some(true)
                } else if d == a || (matches!(d.as_str(), "real" | "double") && matches!(a.as_str(), "real" | "double") && dummy.contains('(') | arg.contains(['(', '?'])) {
                    None
                } else {
                    Some(false)
                }
            }
            _ => Some(false),
        }
    };
    let mut exact = Vec::new();
    let mut possible = Vec::new();
    for (i, dummies) in candidates.iter().enumerate() {
        let least = dummies.iter().filter(|d| !d.starts_with('[')).count();
        if args.len() < least || args.len() > dummies.len() {
            continue;
        }
        let fits: Vec<Option<bool>> = args.iter().zip(dummies).map(|(a, d)| accepts(d.trim_matches(['[', ']']), a)).collect();
        if fits.iter().all(|f| *f == Some(true)) {
            exact.push(i);
        }
        if !fits.contains(&Some(false)) {
            possible.push(i);
        }
    }
    match (&exact[..], &possible[..]) {
        ([one], _) => Some(*one),
        ([], [one]) if complete => Some(*one),
        _ => None,
    }
}

/// the lookup of a generic: every scope outward, the specific procedures declared there and the USEs
/// that may add more.
fn generic_chain(model: &Model, unit: usize, n: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut scope = Some(unit);
    while let Some(s) = scope {
        let u = &model.units[s];
        if let Some(list) = u.specifics.get(n) {
            let found: Vec<Value> = list.iter().map(|name| {
                let mut units = model.units.iter().filter(|c| c.parent == Some(s) && c.lc == *name && c.is_procedure());
                match (units.next(), units.next()) {
                    (Some(c), None) => json!([c.lc, c.line_start]),
                    _ => Value::Null,
                }
            }).collect();
            out.push(json!({"specifics": found}));
        }
        if u.includes > 0 {
            out.push(json!({"include": u.includes}));
        }
        for u in &u.uses {
            // an operator is named in ONLY by its symbol, which is not kept
            if n.starts_with("operator(") && u.only.as_ref().is_none_or(|o| o.iter().any(|x| x == "operator")) || !n.starts_with("operator(") && u.provides(n).is_some() {
                out.push(json!({"use": u.json()}));
            }
        }
        scope = u.parent;
    }
    out
}

/// Resolution inside the file (host association), else the lookup chain for the bindings.
fn resolve(model: &Model, site: &Site) -> Result<usize, Value> {
    let n = site.lc.as_str();
    let mut steps: Vec<Value> = Vec::new();
    let mut deferred = false; // a USE or INCLUDE in the chain may declare `n`
    let mut scope = Some(site.unit);
    while let Some(s) = scope {
        let u = &model.units[s];
        let decide = |result: Result<usize, Value>, steps: &mut Vec<Value>, deferred: bool| -> Result<usize, Value> {
            match result {
                Ok(target) if deferred => {
                    steps.push(json!({"local": {"line": model.units[target].line_start, "name": model.units[target].lc}}));
                    Err(json!({"reason": "scope", "steps": steps}))
                }
                Ok(target) => Ok(target),
                Err(reason) if deferred => {
                    steps.push(json!({"stop": reason}));
                    Err(json!({"reason": "scope", "steps": steps}))
                }
                Err(reason) => Err(json!({"reason": reason})),
            }
        };
        if u.includes > 0 {
            steps.push(json!({"include": u.includes, "scope": s}));
            deferred = true;
        }
        if u.args.iter().any(|a| a == n) {
            return decide(Err("dummy_procedure".into()), &mut steps, deferred);
        }
        if u.proc_pointers.contains(n) {
            return decide(Err("procedure_pointer".into()), &mut steps, deferred);
        }
        if u.intrinsics.contains(n) {
            return decide(Err("intrinsic".into()), &mut steps, deferred);
        }
        if u.generics.contains(n) {
            return decide(Err("generic".into()), &mut steps, deferred);
        }
        if u.stmt_functions.contains(n) {
            return decide(Err("statement_function".into()), &mut steps, deferred);
        }
        if u.externals.contains(n) || (site.kind == "function" && u.scalars.contains(n)) {
            steps.push(json!({"global": {"declared": true}}));
            return Err(json!({"reason": "scope", "steps": steps}));
        }
        // Recursion through the unit's own name.
        if u.lc == n && u.is_procedure() && (u.kind != "function" || u.result.is_some()) {
            return decide(Ok(s), &mut steps, deferred);
        }
        // Internal / module procedures of this scope.
        let mut children = model.units.iter().enumerate().filter(|(_, c)| c.parent == Some(s) && c.lc == n && c.is_procedure() && c.kind != "program");
        if let Some((target, _)) = children.next() {
            if children.next().is_some() {
                return decide(Err("ambiguous".into()), &mut steps, deferred);
            }
            return decide(Ok(target), &mut steps, deferred);
        }
        for u in &u.uses {
            if u.provides(n).is_some() {
                steps.push(json!({"use": u.json(), "scope": s}));
                deferred = true;
            }
        }
        scope = u.parent;
    }
    steps.push(json!({"global": {"declared": false}}));
    Err(json!({"reason": "scope", "steps": steps}))
}

/// the base type `n` seen from `host`: a type of the same scope or of a host scope, else the lookup
/// chain (USE and INCLUDE steps of each scope, innermost first; a later local type) left to `fortran_bindings`.
fn resolve_type(model: &Model, host: Option<usize>, n: &str) -> Result<usize, Value> {
    let mut steps: Vec<Value> = Vec::new();
    let mut scope = host;
    while let Some(s) = scope {
        let u = &model.units[s];
        let inner = !steps.is_empty();
        if u.includes > 0 {
            steps.push(json!({"include": u.includes, "scope": s}));
        }
        let local: Vec<usize> =
            model.derived_types.iter().enumerate().filter(|(_, t)| t.host == Some(s) && t.lc == n).map(|(i, _)| i).collect();
        match local.as_slice() {
            [t] if inner => {
                steps.push(json!({"localType": {"line": model.derived_types[*t].line_start, "name": n}, "scope": s}));
                return Err(json!({"reason": "scope", "steps": steps}));
            }
            [t] => return Ok(*t),
            [_, _, ..] => return Err(json!({"reason": "ambiguous"})),
            [] => {}
        }
        for u in &u.uses {
            if u.provides(n).is_some() {
                steps.push(json!({"use": u.json(), "scope": s}));
            }
        }
        scope = u.parent;
    }
    if steps.is_empty() {
        Err(json!({"reason": "not_found"}))
    } else {
        Err(json!({"reason": "scope", "steps": steps}))
    }
}

/// Removes merged units (target `usize::MAX`: dropped) and remaps indices.
fn merge_units(model: &mut Model, merged: &HashMap<usize, usize>) {
    let find = |mut u: usize| {
        while let Some(&t) = merged.get(&u) {
            u = t;
        }
        u
    };
    for (&alt, _) in merged.iter() {
        let target = find(alt);
        if target == usize::MAX {
            continue;
        }
        let a = model.units[alt].clone();
        let t = &mut model.units[target];
        for arg in a.args {
            if !t.args.contains(&arg) {
                t.args.push(arg);
            }
        }
        t.uses.extend(a.uses);
        t.includes += a.includes;
        t.retyped.extend(a.typed.into_keys().chain(a.retyped));
        for (key, list) in a.specifics {
            t.specifics.entry(key).or_default().extend(list);
        }
        t.optionals.extend(a.optionals);
        for (n, targets) in a.pointer_targets {
            t.pointer_targets.entry(n).or_default().extend(targets);
        }
        for (n, ty) in a.intrinsic_types {
            t.intrinsic_types.entry(n).and_modify(|t| if *t != ty { t.clear() }).or_insert(ty);
        }
        for (dst, src) in [(&mut t.arrays, a.arrays), (&mut t.scalars, a.scalars), (&mut t.externals, a.externals), (&mut t.intrinsics, a.intrinsics),
                           (&mut t.generics, a.generics), (&mut t.types, a.types), (&mut t.stmt_functions, a.stmt_functions),
                           (&mut t.proc_pointers, a.proc_pointers), (&mut t.publics, a.publics), (&mut t.privates, a.privates)] {
            dst.extend(src);
        }
    }
    let mut index = vec![usize::MAX; model.units.len()];
    let mut kept = Vec::new();
    for (i, u) in model.units.iter().enumerate() {
        if !merged.contains_key(&i) {
            index[i] = kept.len();
            kept.push(u.clone());
        }
    }
    let remap = |u: usize| Some(find(u)).filter(|&t| t != usize::MAX).map(|t| index[t]);
    for u in &mut kept {
        u.parent = u.parent.and_then(remap);
    }
    model.sites.retain(|s| remap(s.unit).is_some());
    for s in &mut model.sites {
        s.unit = remap(s.unit).unwrap();
    }
    model.member_refs.retain(|r| remap(r.unit).is_some());
    for r in &mut model.member_refs {
        r.unit = remap(r.unit).unwrap();
    }
    for inc in &mut model.includes {
        inc.unit = inc.unit.and_then(remap);
    }
    for body in &mut model.interface_bodies {
        body.host = body.host.and_then(remap);
    }
    for t in &mut model.derived_types {
        t.host = t.host.and_then(remap);
    }
    for g in &mut model.generic_interfaces {
        g.host = g.host.and_then(remap);
    }
    model.units = kept;
}

pub fn analyze(text: &str) -> Model {
    let form = source_form(text);
    let mut line_starts = vec![0];
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            line_starts.push(i + 1);
        }
    }
    let mut a = Analyzer { line_starts, model: Model { form: Some(form), ..Default::default() }, stack: Vec::new(), shadow: Vec::new(), cpp: Vec::new(), merged: HashMap::new(), statements_in: HashMap::new(), bodies: HashMap::new() };
    for item in statements(text, form) {
        match item {
            Item::Cpp(d, at) => a.cpp(d, at),
            Item::Stmt(s) => a.statement(&s),
        }
    }
    // Units still open at the end of the file end on its last line.
    let last = a.line_starts.len();
    let last = if text.ends_with('\n') { last - 1 } else { last };
    for frame in std::mem::take(&mut a.stack) {
        if let Frame::Unit { unit, .. } = frame {
            if unit < SHADOW && !a.model.units[unit].closed {
                a.model.units[unit].line_end = last.max(a.model.units[unit].line_start);
                if a.model.units[unit].implicit {
                    a.model.units[unit].fragment = true;
                }
            }
        }
    }
    let mut merged = std::mem::take(&mut a.merged);
    let mut model = a.model;
    // Fragments are removed like merged units, their statements counted.
    let fragments: Vec<usize> = model.units.iter().enumerate().filter(|(_, u)| u.fragment).map(|(i, _)| i).collect();
    if !fragments.is_empty() {
        model.unparsed_statements = a.statements_in.iter().filter(|(u, _)| fragments.contains(u)).map(|(_, n)| n).sum();
        model.sites.retain(|s| !fragments.contains(&s.unit));
        model.member_refs.retain(|r| !fragments.contains(&r.unit));
        for inc in &mut model.includes {
            if inc.unit.is_some_and(|u| fragments.contains(&u)) {
                inc.unit = None;
            }
        }
        for body in &mut model.interface_bodies {
            if body.host.is_some_and(|u| fragments.contains(&u)) {
                body.host = None;
            }
        }
        for t in &mut model.derived_types {
            if t.host.is_some_and(|u| fragments.contains(&u)) {
                t.host = None;
            }
        }
        for g in &mut model.generic_interfaces {
            if g.host.is_some_and(|u| fragments.contains(&u)) {
                g.host = None;
            }
        }
        for u in &mut model.units {
            if u.parent.is_some_and(|p| fragments.contains(&p)) {
                u.parent = None;
            }
        }
        for f in &fragments {
            merged.insert(*f, usize::MAX);
        }
    }
    if !merged.is_empty() {
        merge_units(&mut model, &merged);
    }
    let sites = std::mem::take(&mut model.sites);
    model.sites = sites
        .into_iter()
        .map(|mut s| {
            // a call through a local procedure pointer that is given one procedure and never passed on
            // reaches that procedure
            let u = &model.units[s.unit];
            if let (true, true, Some([target])) = (matches!(s.kind, "call" | "function"), u.is_procedure(), u.pointer_targets.get(&s.lc).map(Vec::as_slice)) {
                if !target.is_empty() && u.proc_pointers.contains(&s.lc) {
                    s.lc = target.clone();
                }
            }
            s.resolution = if s.kind == "operator" { Err(json!({"reason": "generic"})) } else { resolve(&model, &s) };
            // what a generic may be, for the choice by the types of the arguments
            if let Err(chain) = &mut s.resolution {
                let steps = chain["steps"].as_array();
                if chain["reason"] == "generic" || steps.is_some_and(|s| s.iter().any(|x| x.get("use").is_some() || x["stop"] == "generic")) {
                    chain["generic"] = Value::Array(generic_chain(&model, s.unit, &s.lc));
                    chain["argTypes"] = json!(s.args);
                }
            }
            s
        })
        .collect();
    let bases: Vec<Option<Result<usize, Value>>> =
        model.derived_types.iter().map(|t| t.extends.as_ref().map(|b| resolve_type(&model, t.host, b))).collect();
    for (t, base) in model.derived_types.iter_mut().zip(bases) {
        t.base = base;
    }
    // the types of the components, and of the variable each member reference starts from (declared in
    // its unit or in a host)
    let components: Vec<Vec<Result<usize, Value>>> =
        model.derived_types.iter().map(|t| t.components.iter().map(|(_, ty)| resolve_type(&model, t.host, ty)).collect()).collect();
    for (t, types) in model.derived_types.iter_mut().zip(components) {
        t.component_types = types;
    }
    let types: Vec<Option<(String, Result<usize, Value>)>> = model.member_refs.iter().map(|r| {
        let mut scope = Some(r.unit);
        while let Some(s) = scope {
            let u = &model.units[s];
            let n = &r.names[0];
            if u.retyped.contains(n) {
                return None;
            }
            if let Some(ty) = u.typed.get(n) {
                return Some((ty.clone(), resolve_type(&model, Some(s), ty)));
            }
            if u.arrays.contains(n) || u.scalars.contains(n) || u.args.contains(n) || u.result.as_ref() == Some(n) {
                return None;
            }
            scope = u.parent;
        }
        None
    }).collect();
    for (r, ty) in model.member_refs.iter_mut().zip(types) {
        r.ty = ty;
    }
    model
}

/// Module entity table for `fortran_bindings`: own procedures, data, types,
/// generics, externals, visibility and the USEs it re-exports.
pub fn module_entities(model: &Model, unit: usize) -> Value {
    let u = &model.units[unit];
    let mut procedures: HashMap<String, usize> = HashMap::new();
    for c in model.units.iter().filter(|c| c.parent == Some(unit) && c.is_procedure()) {
        procedures.insert(c.lc.clone(), c.line_start);
    }
    let sorted = |s: &HashSet<String>| {
        let mut v: Vec<&String> = s.iter().collect();
        v.sort();
        v.into_iter().cloned().collect::<Vec<_>>()
    };
    let mut data: HashSet<String> = u.arrays.clone();
    data.extend(u.scalars.iter().cloned());
    data.extend(u.proc_pointers.iter().cloned());
    json!({"procedures": procedures, "data": sorted(&data), "types": sorted(&u.types), "generics": sorted(&u.generics),
           "externals": sorted(&u.externals), "public": sorted(&u.publics), "private": sorted(&u.privates),
           "specifics": u.specifics, "defaultPrivate": u.default_private, "includes": u.includes,
           "uses": u.uses.iter().map(Use::json).collect::<Vec<_>>()})
}

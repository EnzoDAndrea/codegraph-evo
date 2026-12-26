// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Groovy declarations
//! and call expressions, following the Groovy 4 (Parrot) grammar for what the graph uses:
//! package and imports; classes, interfaces, traits, enums, records and annotation types
//! (nesting, anonymous classes, supertypes as written); methods and constructors
//! (parameters, defaults, varargs); script classes (top-level methods and statements);
//! call expressions with receiver kind, argument count and closure depth, including
//! command expressions (`foo a, b`, `a b c d`) decided as Parrot does
//! (`SemanticPredicates.isInvalidLocalVariableDeclaration`).

use crate::lexer::{tokenize, Kind, Token};

#[derive(Debug, Clone)]
pub struct Class {
    pub name: String,      // simple name (anonymous: `Outer$1`)
    pub qualified: String, // package.Outer$Inner
    pub kind: &'static str,
    pub line: usize,
    pub last_line: usize,
    pub outer: Option<usize>,
    pub extends: Vec<String>,
    pub implements: Vec<String>,
    pub script: bool,
    /// Fields and properties declared in the class body.
    pub fields: Vec<String>,
    /// the written type of each typed field
    pub field_types: Vec<(String, String)>,
    /// (element, annotation as written) of the class and its fields
    pub annotations: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct Method {
    pub class: usize,
    pub name: String, // `<init>` for constructors, `run` for the script body
    pub params: usize,
    pub min_params: usize,
    pub varargs: bool,
    pub line: usize,
    pub last_line: usize,
    pub is_static: bool,
    pub synthetic: bool,
    pub has_body: bool,
    /// Parameters and every name declared inside (locals, closure and loop variables):
    /// a call of such a name may be a closure call.
    pub locals: Vec<String>,
    /// Parameter types as written, without type arguments (`java.lang.Object` when
    /// untyped, `T[]` for `T...`), as the Groovy AST keeps them before resolution.
    pub param_types: Vec<String>,
    /// the written result type, and the tokens from the parameter list to the end of the body
    pub result: Option<String>,
    pub tokens: (usize, usize),
    /// (element, annotation as written) of the method and its parameters
    pub annotations: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Receiver {
    Implicit,
    This,
    Super,
    Var(String),
    Expr,
    New,
}

#[derive(Debug, Clone)]
pub struct Call {
    pub class: usize,
    pub method: Option<usize>,
    pub kind: &'static str, // method, safe, spread, ctor, this_ctor, super_ctor
    pub name: String,
    pub receiver: Receiver,
    pub args: Option<usize>, // None: not countable (spread argument)
    pub line: usize,
    pub column: usize,
    pub closure_depth: usize,
    pub start: usize,
    pub end: usize,
    /// Position fixed by the Groovy rules (not moved to the path start).
    pub fixed: bool,
    /// In the arguments of an enum constant (absent from the Groovy AST before semantic
    /// analysis: not verifiable by the oracle).
    pub enum_constant: bool,
    /// the path of the receiver, from a written type, `this` or a name of the class (`receivers.rs`)
    pub path: Option<Vec<serde_json::Value>>,
    /// the collections whose closures the call stands in, when every closure around it is one
    pub closures: Option<Vec<serde_json::Value>>,
    /// the runtime type of each argument, `null` when the source does not prove it
    pub arg_types: Option<Vec<serde_json::Value>>,
    /// `T.&m`, `T::m`: the method is named, not called
    pub value: bool,
    /// what the name is instead of a method of the class: a parameter or a variable of a closure
    /// (`local_variable`); a category in force may have the method (`category`)
    pub reason: Option<&'static str>,
}

/// an operator applied to a value whose type the source writes: a call when the class defines it.
#[derive(Debug, Clone)]
pub struct Operator {
    pub method: usize,
    pub name: &'static str,
    pub path: Vec<serde_json::Value>,
    pub line: usize,
    pub column: usize,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone)]
pub struct Import {
    pub path: String,
    pub member: Option<String>,
    pub alias: Option<String>,
    pub star: bool,
    pub is_static: bool,
    pub line: usize,
}

#[derive(Debug, Default)]
pub struct Model {
    pub package: Option<String>,
    pub imports: Vec<Import>,
    pub classes: Vec<Class>,
    pub methods: Vec<Method>,
    pub calls: Vec<Call>,
    pub operators: Vec<Operator>,
    /// (class as written, method) given by the metaclass: `E.metaClass.m = …`; `""` for the metaclass of a
    /// value, `*` for a name the source does not write
    pub metaclass: Vec<(String, String)>,
}

const MODIFIERS: &[&str] = &[
    "public", "protected", "private", "static", "abstract", "final", "transient", "volatile", "synchronized", "native", "strictfp",
    "default", "sealed", "non", "def", "var",
];
const PRIMITIVES: &[&str] = &["int", "long", "short", "byte", "char", "boolean", "float", "double", "void"];
const TYPE_KEYWORDS: &[&str] = &["class", "interface", "trait", "enum", "record"];
const STATEMENT_KEYWORDS: &[&str] = &[
    "if", "else", "for", "while", "do", "switch", "case", "try", "catch", "finally", "return", "throw", "break", "continue", "assert",
    "synchronized", "yield",
];

#[derive(Clone, Copy)]
struct Ctx {
    class: usize,
    method: Option<usize>,
    closures: usize,
}

/// What an expression is, for the receiver of a call on it.
#[derive(Clone, Debug)]
struct Ex {
    start: usize, // token index
    recv: Receiver,
    name: Option<String>, // plain identifier
    callable: bool,       // ends with a call (no command arguments may follow)
    /// The last call of the path so far: positioned at the start of the whole path when
    /// it ends the path, at its argument list when more path elements follow (Parrot).
    pending: Option<usize>,
}

struct P {
    /// the annotations read since the last declaration started
    pending_annotations: Vec<String>,
    t: Vec<Token>,
    i: usize,
    m: Model,
    anon: Vec<usize>, // anonymous class counter per top-level class
    file_stem: String,
    suppress: usize,
    no_colon: usize,
    /// inside a switch body `yield` is the statement; elsewhere a method name.
    switch_depth: usize,
    /// the expression being parsed starts a statement (its head may take command
    /// arguments starting with `(`, `[` or `*`)
    statement_head: bool,
    /// the command head stopped before `(`/`[`/`*` that start its first argument
    command_open: bool,
    /// the last command arguments held a spread
    command_spread: bool,
    last_closure: Option<usize>,
    enum_args: usize,
    statement_level: bool,
    /// The dynamic member name (`a."${m}"`) just selected: a command on it is a dynamic call.
    last_dynamic: Option<usize>,
    command_args_depth: usize,
    link_args: Option<usize>,
    paren_depth: usize,
    /// The property just selected (`a.b`), for a command expression `a.b c`.
    last_member: Option<(&'static str, String, Receiver, usize)>,
    /// a command expression was formed (by `command`, or by
    /// arguments whose single argument is one: Parrot then reads `f (…)` as a command).
    formed_command: bool,
    /// The single argument of the arguments just parsed formed a command.
    args_first_formed: bool,
    /// The command chain just parsed ended with a property link.
    chain_property_end: bool,
}

fn is_ident(t: Option<&Token>) -> bool {
    t.is_some_and(|t| t.kind == Kind::Ident)
}

impl P {
    fn tok(&self, k: usize) -> Option<&Token> {
        self.t.get(k)
    }
    fn cur(&self) -> Option<&Token> {
        self.t.get(self.i)
    }
    fn text(&self, k: usize) -> &str {
        self.t.get(k).map(|t| t.text.as_str()).unwrap_or("")
    }
    fn at(&self, s: &str) -> bool {
        self.cur().is_some_and(|t| t.text == s && t.kind != Kind::Str)
    }
    fn op_at(&self, k: usize, s: &str) -> bool {
        self.t.get(k).is_some_and(|t| t.kind == Kind::Op && t.text == s)
    }
    fn nl(&self) -> bool {
        self.cur().is_some_and(|t| t.kind == Kind::Newline)
    }
    fn skip_nl(&mut self) {
        while self.nl() {
            self.i += 1;
        }
    }
    fn skip_sep(&mut self) {
        while self.nl() || self.at(";") {
            self.i += 1;
        }
    }
    /// Index of the next non-newline token from `k`.
    fn next_sig(&self, mut k: usize) -> usize {
        while self.t.get(k).is_some_and(|t| t.kind == Kind::Newline) {
            k += 1;
        }
        k
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.at(s) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn line(&self, k: usize) -> usize {
        self.t.get(k).or(self.t.last()).map(|t| t.line).unwrap_or(1)
    }
    fn prev_line(&self) -> usize {
        // a group or a literal left open ends past the last token
        let mut k = self.i.min(self.t.len());
        while k > 0 {
            k -= 1;
            if self.t[k].kind != Kind::Newline {
                // the last line of a multi-line token (a `'''…'''` string)
                return self.t[k].line + self.t[k].text.matches('\n').count();
            }
        }
        1
    }

    /// Skips a balanced group starting at the opener at `self.i`.
    fn skip_group(&mut self) {
        let (open, close) = match self.text(self.i) {
            "(" => ("(", ")"),
            "[" => ("[", "]"),
            "{" => ("{", "}"),
            "<" => ("<", ">"),
            _ => return,
        };
        let mut depth = 0i32;
        while let Some(t) = self.cur() {
            if t.kind == Kind::Op {
                if t.text == open {
                    depth += 1;
                } else if t.text == close {
                    depth -= 1;
                    if depth == 0 {
                        self.i += 1;
                        return;
                    }
                }
            }
            self.i += 1;
        }
    }

    fn annotations(&mut self) {
        loop {
            self.skip_nl();
            if self.at("@") && !(is_ident(self.tok(self.i + 1)) && self.text(self.i + 1) == "interface") {
                let from = self.i;
                self.record_annotation_from(from);
                self.i += 1;
                // qualified annotation name: Ident ('.' Ident)*
                if is_ident(self.cur()) {
                    self.i += 1;
                }
                while self.at(".") && is_ident(self.tok(self.i + 1)) {
                    self.i += 2;
                }
                if self.at("(") {
                    self.suppress += 1;
                    self.skip_group();
                    self.suppress -= 1;
                }
            } else {
                return;
            }
        }
    }

    /// the annotation starting at token `from` (`@` name [`(` … `)`]), as written.
    fn record_annotation_from(&mut self, from: usize) {
        let mut k = from + 1;
        let mut text = String::from("@");
        if is_ident(self.tok(k)) {
            text.push_str(self.text(k));
            k += 1;
        }
        while self.text(k) == "." && is_ident(self.tok(k + 1)) {
            text.push('.');
            text.push_str(self.text(k + 1));
            k += 2;
        }
        if self.text(k) == "(" {
            let mut depth = 0i32;
            while k < self.t.len() {
                let t = self.text(k);
                if t == "(" { depth += 1 } else if t == ")" { depth -= 1 }
                text.push_str(t);
                k += 1;
                if depth == 0 {
                    break;
                }
            }
        }
        self.pending_annotations.push(text);
    }

    fn take_annotations(&mut self, element: &str) -> Vec<(String, String)> {
        std::mem::take(&mut self.pending_annotations).into_iter().map(|a| (element.to_owned(), a)).collect()
    }

    /// the annotations of each parameter between `open` and `close` (the parameter is
    /// the last identifier of its segment before a default value).
    fn param_annotations(&self, open: usize, close: usize) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut segment: Vec<String> = Vec::new();
        let mut name: Option<String> = None;
        let mut depth = 0i32;
        let mut default = false;
        let mut k = open + 1;
        let flush = |segment: &mut Vec<String>, name: &mut Option<String>, out: &mut Vec<(String, String)>| {
            let n = name.take().unwrap_or_default();
            for a in segment.drain(..) {
                out.push((format!("parameter:{n}"), a));
            }
        };
        while k < close {
            let t = self.text(k);
            if depth == 0 && t == "@" && is_ident(self.tok(k + 1)) {
                let mut text = format!("@{}", self.text(k + 1));
                k += 2;
                while self.text(k) == "." && is_ident(self.tok(k + 1)) {
                    text.push('.');
                    text.push_str(self.text(k + 1));
                    k += 2;
                }
                if self.text(k) == "(" {
                    let mut d = 0i32;
                    while k < close {
                        let x = self.text(k);
                        if x == "(" { d += 1 } else if x == ")" { d -= 1 }
                        text.push_str(x);
                        k += 1;
                        if d == 0 { break; }
                    }
                }
                segment.push(text);
                continue;
            }
            match t {
                "(" | "[" | "{" | "<" => depth += 1,
                ")" | "]" | "}" | ">" => depth -= 1,
                "," if depth == 0 => {
                    flush(&mut segment, &mut name, &mut out);
                    default = false;
                }
                "=" if depth == 0 => default = true,
                _ => {
                    if depth == 0 && !default && is_ident(self.tok(k)) {
                        name = Some(t.to_owned());
                    }
                }
            }
            k += 1;
        }
        flush(&mut segment, &mut name, &mut out);
        out
    }

    /// annotations of a local variable; their arguments are code the reference visits
    /// (`@Ann(elem = { owner.answer() }) def aLocal`).
    fn local_annotations(&mut self, ctx: Ctx) {
        loop {
            self.skip_nl();
            if self.at("@") && !(is_ident(self.tok(self.i + 1)) && self.text(self.i + 1) == "interface") {
                self.i += 1;
                if is_ident(self.cur()) {
                    self.i += 1;
                }
                while self.at(".") && is_ident(self.tok(self.i + 1)) {
                    self.i += 2;
                }
                if self.at("(") {
                    self.args(ctx);
                }
            } else {
                return;
            }
        }
    }

    /// Modifiers and annotations; returns (static, any modifier seen).
    fn modifiers(&mut self) -> (bool, bool) {
        let mut st = false;
        let mut any = false;
        loop {
            self.annotations();
            if is_ident(self.cur()) && MODIFIERS.contains(&self.text(self.i)) {
                if self.text(self.i) == "non" && self.op_at(self.i + 1, "-") {
                    self.i += 3;
                    any = true;
                    continue;
                }
                // `def`/`var` are type-like, still modifiers here.
                if self.text(self.i) == "static" {
                    st = true;
                }
                if self.text(self.i) == "default" && (self.op_at(self.i + 1, ":") || self.op_at(self.i + 1, "->")) {
                    return (st, any);
                }
                self.i += 1;
                any = true;
            } else {
                return (st, any);
            }
        }
    }

    /// A type at `self.i`: `a.b.C<…>[]`. Returns its text.
    fn ty(&mut self) -> Option<String> {
        let start = self.i;
        if !is_ident(self.cur()) {
            return None;
        }
        let mut name = self.text(self.i).to_string();
        self.i += 1;
        while self.at(".") && is_ident(self.tok(self.i + 1)) {
            name.push('.');
            name.push_str(self.text(self.i + 1));
            self.i += 2;
        }
        if self.at("<") {
            self.skip_generics();
        }
        while self.at("[") && self.op_at(self.i + 1, "]") {
            self.i += 2;
        }
        if self.at("...") || (self.at(".") && self.op_at(self.i + 1, ".") && self.op_at(self.i + 2, ".")) {
            // varargs marker handled by params
        }
        if self.i == start {
            None
        } else {
            Some(name)
        }
    }

    fn skip_generics(&mut self) {
        let mut depth = 0;
        while let Some(t) = self.cur() {
            match t.text.as_str() {
                "<" => depth += 1,
                ">" => {
                    depth -= 1;
                    if depth == 0 {
                        self.i += 1;
                        return;
                    }
                }
                ">>=" | ">>>=" => {
                    self.i += 1;
                    return;
                }
                "(" | ")" | "{" | "}" | ";" | "=" => return,
                _ => {}
            }
            if t.kind == Kind::Newline && depth == 0 {
                return;
            }
            self.i += 1;
        }
    }

    // ------------------------------------------------------------------ file level

    fn file(&mut self) {
        self.skip_sep();
        // Package annotations: only when `package` follows.
        let save = self.i;
        self.annotations();
        if !(is_ident(self.cur()) && self.text(self.i) == "package") {
            self.i = save;
        }
        if is_ident(self.cur()) && self.text(self.i) == "package" {
            self.i += 1;
            let mut name = String::new();
            while is_ident(self.cur()) || self.at(".") {
                name.push_str(self.text(self.i));
                self.i += 1;
            }
            self.m.package = Some(name);
        }
        self.pending_annotations.clear();
        let mut script: Option<usize> = None;
        let mut script_stmts: Option<usize> = None;
        loop {
            self.skip_sep();
            if self.i >= self.t.len() {
                break;
            }
            let save = self.i;
            // annotations may precede an import (`@Grab(…) import …`)
            self.annotations();
            if is_ident(self.cur()) && self.text(self.i) == "import" {
                self.import();
                continue;
            }
            self.i = save;
            self.pending_annotations.clear();
            let decl_line = self.line(self.i);
            let (st, any) = self.modifiers();
            if self.type_decl(None, decl_line) {
                continue;
            }
            // Top-level method declaration: needs a type, `def` or a modifier before name(…){
            if let Some(end) = self.method_head(any) {
                let class = *script.get_or_insert_with(|| self.script_class());
                self.method(class, end, st, None, decl_line);
                continue;
            }
            // Script statement.
            self.i = save;
            let class = *script.get_or_insert_with(|| self.script_class());
            let run = *script_stmts.get_or_insert_with(|| {
                self.m.methods.push(Method {
                    class,
                    name: "run".into(),
                    params: 0,
                    min_params: 0,
                    varargs: false,
                    line: 0,
                    last_line: 0,
                    is_static: false,
                    synthetic: true,
                    has_body: true,
                    locals: vec![],
                    param_types: vec![],
                    result: None,
                    tokens: (0, 0),
                    annotations: vec![],
                });
                self.m.methods.len() - 1
            });
            let ctx = Ctx { class, method: Some(run), closures: 0 };
            let before = self.i;
            self.script_extent(class, self.line(self.i));
            self.statement(ctx);
            if self.i == before {
                self.i += 1;
            }
            self.script_extent(class, self.prev_line());
        }
        self.empty_script();
    }

    /// A file with neither classes nor statements is an empty script (no position).
    fn empty_script(&mut self) {
        if self.m.classes.is_empty() {
            let c = self.script_class();
            self.m.classes[c].line = 0;
        }
    }

    /// The script class spans its first to its last top-level statement.
    fn script_extent(&mut self, class: usize, line: usize) {
        let c = &mut self.m.classes[class];
        if c.line == 0 || line < c.line {
            c.line = line;
        }
        c.last_line = c.last_line.max(line);
    }

    fn script_class(&mut self) -> usize {
        let qualified = match &self.m.package {
            Some(p) if !p.is_empty() => format!("{p}.{}", self.file_stem),
            _ => self.file_stem.clone(),
        };
        self.m.classes.push(Class {
            name: self.file_stem.clone(),
            qualified,
            kind: "script",
            line: 0,
            last_line: 0,
            outer: None,
            extends: vec!["groovy.lang.Script".into()],
            implements: vec![],
            script: true,
            fields: vec![],
            field_types: vec![],
            annotations: vec![],
        });
        self.m.classes.len() - 1
    }

    fn import(&mut self) {
        let line = self.line(self.i);
        self.i += 1;
        let is_static = is_ident(self.cur()) && self.text(self.i) == "static";
        if is_static {
            self.i += 1;
        }
        let mut parts = Vec::new();
        let mut star = false;
        loop {
            if is_ident(self.cur()) {
                parts.push(self.text(self.i).to_string());
                self.i += 1;
            } else if self.at("*") {
                star = true;
                self.i += 1;
            }
            if self.at(".") {
                self.i += 1;
            } else {
                break;
            }
        }
        let alias = if is_ident(self.cur()) && self.text(self.i) == "as" {
            self.i += 1;
            let a = self.text(self.i).to_string();
            self.i += 1;
            Some(a)
        } else {
            None
        };
        let member = if is_static && !star { parts.pop() } else { None };
        self.m.imports.push(Import { path: parts.join("."), member, alias, star, is_static, line });
    }

    fn declare_local(&mut self, ctx: Ctx, name: &str) {
        if let Some(m) = ctx.method {
            if !self.m.methods[m].locals.iter().any(|n| n == name) {
                self.m.methods[m].locals.push(name.to_string());
            }
        }
    }

    /// Identifiers declared by a parameter list between `from` and `to` (exclusive): the
    /// last identifier of each top-level comma segment before any `=`.
    fn param_list_names(&self, from: usize, to: usize) -> Vec<String> {
        let mut names = Vec::new();
        let (mut depth, mut last, mut default) = (0i32, None, false);
        for k in from..to.min(self.t.len()) {
            let t = &self.t[k];
            match (t.kind.clone(), t.text.as_str()) {
                (Kind::Op, "(" | "[" | "<") => depth += 1,
                (Kind::Op, ")" | "]" | ">") => depth -= 1,
                (Kind::Op, ",") if depth == 0 => {
                    names.extend(last.take());
                    default = false;
                }
                (Kind::Op, "=") if depth == 0 => default = true,
                (Kind::Ident, _) if depth == 0 && !default => last = Some(t.text.clone()),
                _ => {}
            }
        }
        names.extend(last);
        names
    }

    /// Types of the parameters between `from` and `to`: per top-level segment, the tokens
    /// before the name (annotations, `final` and type arguments dropped).
    fn param_types(&self, from: usize, to: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut segment: Vec<usize> = Vec::new();
        let mut depth = 0i32;
        let mut k = from;
        let flush = |segment: &Vec<usize>, out: &mut Vec<String>| {
            if segment.is_empty() {
                return;
            }
            // up to a top-level `=` (default value; annotation arguments may hold `=`)
            let mut level = 0i32;
            let end = segment
                .iter()
                .position(|&j| {
                    match self.t[j].text.as_str() {
                        "(" | "[" | "{" => level += 1,
                        ")" | "]" | "}" => level -= 1,
                        _ => {}
                    }
                    level == 0 && self.t[j].text == "="
                })
                .unwrap_or(segment.len());
            let seg = &segment[..end];
            let mut ty = String::new();
            let mut i = 0;
            let mut angle = 0;
            let name_at = seg.iter().rposition(|&j| self.t[j].kind == Kind::Ident).unwrap_or(0);
            while i < name_at {
                let t = &self.t[seg[i]];
                match t.text.as_str() {
                    "@" => {
                        // annotation: @Name[.Name][(…)]
                        i += 2;
                        while i + 1 < seg.len() && self.t[seg[i]].text == "." {
                            i += 2;
                        }
                        if i < seg.len() && self.t[seg[i]].text == "(" {
                            let mut d = 0;
                            while i < seg.len() {
                                match self.t[seg[i]].text.as_str() {
                                    "(" => d += 1,
                                    ")" => {
                                        d -= 1;
                                        if d == 0 {
                                            i += 1;
                                            break;
                                        }
                                    }
                                    _ => {}
                                }
                                i += 1;
                            }
                        }
                        continue;
                    }
                    "<" => angle += 1,
                    ">" => angle -= 1,
                    "final" | "def" | "var" => {}
                    "..." | ".." if angle == 0 => {
                        ty.push_str("[]");
                        i += if t.text == ".." { 2 } else { 1 };
                        continue;
                    }
                    _ if angle == 0 && t.kind != Kind::Newline => ty.push_str(&t.text),
                    _ => {}
                }
                i += 1;
            }
            // an untyped vararg (`... args`) is an Object array
            out.push(if ty.is_empty() { "java.lang.Object".to_string() } else if ty == "[]" { "java.lang.Object[]".to_string() } else { ty });
        };
        while k < to {
            let t = &self.t[k];
            match t.text.as_str() {
                "(" | "[" | "{" | "<" if t.kind == Kind::Op => depth += 1,
                ")" | "]" | "}" | ">" if t.kind == Kind::Op => depth -= 1,
                "," if depth == 0 && t.kind == Kind::Op => {
                    flush(&segment, &mut out);
                    segment.clear();
                    k += 1;
                    continue;
                }
                _ => {}
            }
            if t.kind != Kind::Newline {
                segment.push(k);
            }
            k += 1;
        }
        flush(&segment, &mut out);
        out
    }

    /// `record` declares a type only with a header after the name (`record R(…)`,
    /// `record R<T>(…)`); otherwise it is a name (`record instanceof T`).
    fn type_declaration_at(&self, k: usize) -> bool {
        self.text(k) != "record" || self.op_at(self.next_sig(k + 2), "(") || self.op_at(self.next_sig(k + 2), "<")
    }

    fn qualified(&self, outer: Option<usize>, name: &str) -> String {
        match outer {
            Some(o) => format!("{}${name}", self.m.classes[o].qualified),
            None => match &self.m.package {
                Some(p) if !p.is_empty() => format!("{p}.{name}"),
                _ => name.to_string(),
            },
        }
    }

    /// Type declaration at `self.i` (after modifiers). True when one was parsed.
    fn type_decl(&mut self, outer: Option<usize>, start_line: usize) -> bool {
        let kind = if self.at("@") && self.text(self.i + 1) == "interface" {
            self.i += 2;
            "annotation"
        } else if is_ident(self.cur()) && TYPE_KEYWORDS.contains(&self.text(self.i)) && is_ident(self.tok(self.i + 1)) && self.type_declaration_at(self.i) {
            let k = self.text(self.i).to_string();
            self.i += 1;
            match k.as_str() {
                "class" => "class",
                "interface" => "interface",
                "trait" => "trait",
                "enum" => "enum",
                _ => "record",
            }
        } else {
            return false;
        };
        let name = self.text(self.i).to_string();
        self.i += 1;
        if self.at("<") {
            self.skip_generics();
        }
        let qualified = self.qualified(outer, &name);
        let annotations = self.take_annotations("type");
        self.m.classes.push(Class {
            name: name.clone(),
            qualified,
            kind,
            line: start_line,
            last_line: start_line,
            outer,
            extends: vec![],
            implements: vec![],
            script: false,
            fields: vec![],
            field_types: vec![],
            annotations,
        });
        let class = self.m.classes.len() - 1;
        if self.at("(") {
            // record components
            let open = self.i;
            self.suppress += 1;
            self.skip_group();
            self.suppress -= 1;
            let names = self.param_list_names(open + 1, self.i - 1);
            self.m.classes[class].fields.extend(names);
        }
        loop {
            self.skip_nl();
            let word = if is_ident(self.cur()) { self.text(self.i).to_string() } else { String::new() };
            match word.as_str() {
                "extends" | "implements" | "permits" => {
                    self.i += 1;
                    loop {
                        self.skip_nl();
                        self.annotations();
                        let Some(t) = self.ty() else { break };
                        match word.as_str() {
                            "extends" if kind == "interface" || kind == "trait" && false => self.m.classes[class].implements.push(t),
                            "extends" => self.m.classes[class].extends.push(t),
                            "implements" => self.m.classes[class].implements.push(t),
                            _ => {}
                        }
                        self.skip_nl();
                        if !self.eat(",") {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
        self.skip_nl();
        if self.at("{") {
            self.class_body(class, kind == "enum", kind == "record");
        }
        // Groovy compiles an interface with method bodies (default methods) as a trait.
        if kind == "interface" && self.m.methods.iter().any(|m| m.class == class && m.has_body) {
            self.m.classes[class].kind = "trait";
        }
        true
    }

    fn class_body(&mut self, class: usize, is_enum: bool, record: bool) {
        self.i += 1; // {
        if is_enum {
            self.enum_constants(class);
        }
        loop {
            self.skip_sep();
            if self.i >= self.t.len() {
                break;
            }
            if self.at("}") {
                self.m.classes[class].last_line = self.line(self.i);
                self.i += 1;
                return;
            }
            let before = self.i;
            self.member(class, record);
            if self.i == before {
                self.i += 1;
            }
        }
    }

    fn enum_constants(&mut self, class: usize) {
        let ctx = Ctx { class, method: None, closures: 0 };
        loop {
            self.skip_nl();
            self.annotations();
            if !is_ident(self.cur()) {
                break;
            }
            // A member declaration ends the constant list (missing `;`).
            let after = self.next_sig(self.i + 1);
            if !(self.op_at(after, ",") || self.op_at(after, ";") || self.op_at(after, "(") || self.op_at(after, "{") || self.op_at(after, "}")) {
                break;
            }
            if MODIFIERS.contains(&self.text(self.i)) || TYPE_KEYWORDS.contains(&self.text(self.i)) {
                break;
            }
            let constant = self.text(self.i).to_string();
            self.m.classes[class].fields.push(constant);
            self.i += 1;
            if self.at("(") {
                self.enum_args += 1;
                self.args(ctx);
                self.enum_args -= 1;
            }
            if self.at("{") {
                // constant body: anonymous enum class
                let anon = self.anonymous(class);
                self.m.classes[anon].kind = "enum";
                self.class_body(anon, false, false);
            }
            self.skip_nl();
            if !self.eat(",") {
                break;
            }
        }
        self.skip_nl();
        self.eat(";");
    }

    /// Anonymous classes are numbered per enclosing class (`Outer$Inner$1`).
    fn anonymous(&mut self, from: usize) -> usize {
        if self.anon.len() < self.m.classes.len() + 1 {
            self.anon.resize(self.m.classes.len() + 1, 0);
        }
        self.anon[from] += 1;
        let n = self.anon[from];
        let name = format!("{}${n}", self.m.classes[from].name);
        let qualified = format!("{}${n}", self.m.classes[from].qualified);
        let line = self.line(self.i);
        self.m.classes.push(Class {
            name,
            qualified,
            kind: "class",
            line,
            last_line: line,
            outer: Some(from),
            extends: vec![],
            implements: vec![],
            script: false,
            fields: vec![],
            field_types: vec![],
            annotations: vec![],
        });
        self.m.classes.len() - 1
    }

    /// `[<T>] [type|def|void] name (` … `)` [throws …] `{` : the index of `(` when this is
    /// a method declaration head (`typed` = a modifier was seen).
    fn method_head(&mut self, typed: bool) -> Option<usize> {
        let save = self.i;
        if self.at("<") {
            self.skip_generics();
        }
        let mut has_type = typed;
        // Type then name, or name directly (needs a modifier).
        let first = self.i;
        if is_ident(self.cur()) || self.cur().is_some_and(|t| t.kind == Kind::Str) {
            let ty_end = {
                let s = self.i;
                let t = if is_ident(self.cur()) { self.ty() } else { None };
                let e = self.i;
                self.i = s;
                t.map(|_| e)
            };
            if let Some(e) = ty_end {
                // Parrot: a simple lower-case type (`task foo(…) {}`) is a command
                // expression, not a method declaration (primitives and `void` excepted).
                let simple = e == self.i + 1;
                let ty = self.text(self.i);
                let lower = ty.chars().next().is_some_and(|c| c.is_lowercase()) && !PRIMITIVES.contains(&ty);
                if (is_ident(self.tok(e)) || self.tok(e).is_some_and(|t| t.kind == Kind::Str)) && self.op_at(e + 1, "(") && !(simple && lower && !typed) {
                    has_type = true;
                    self.i = e;
                }
            }
            let _ = first;
            if (is_ident(self.cur()) || self.cur().is_some_and(|t| t.kind == Kind::Str)) && self.op_at(self.i + 1, "(") && has_type {
                let paren = self.i + 1;
                // must be followed by `{` (or throws) for a script/class method; abstract
                // (`;`/newline) is allowed when typed by modifiers in class bodies.
                let mut k = paren;
                let mut depth = 0;
                while k < self.t.len() {
                    match self.t[k].text.as_str() {
                        "(" if self.t[k].kind == Kind::Op => depth += 1,
                        ")" if self.t[k].kind == Kind::Op => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    k += 1;
                }
                let after = self.next_sig(k + 1);
                if self.op_at(after, "{") || self.text(after) == "throws" || typed {
                    return Some(paren);
                }
            }
        }
        self.i = save;
        None
    }

    fn params(&mut self) -> (usize, usize, bool, Vec<String>, Vec<String>) {
        // at `(`
        let open = self.i;
        self.skip_group();
        let close = self.i - 1;
        let mut count = 0;
        let mut defaults = 0;
        let mut varargs = false;
        let mut depth = 0;
        let mut any = false;
        let mut seg_default = false;
        let mut seg_var = false;
        let mut names = Vec::new();
        let mut seg_name: Option<String> = None;
        let mut seg_array = false;
        for k in open + 1..close {
            let t = &self.t[k];
            if t.kind == Kind::Newline {
                continue;
            }
            if depth == 0 && !seg_default && t.kind == Kind::Ident {
                seg_name = Some(t.text.clone());
            }
            if depth == 0 && !seg_default && t.text == "[" && self.op_at(k + 1, "]") {
                seg_array = true;
            }
            match t.text.as_str() {
                "(" | "[" | "{" | "<" if t.kind == Kind::Op => depth += 1,
                ")" | "]" | "}" | ">" if t.kind == Kind::Op => depth -= 1,
                "," if depth == 0 && t.kind == Kind::Op => {
                    count += 1;
                    if seg_default {
                        defaults += 1;
                    }
                    names.extend(seg_name.take());
                    seg_default = false;
                    seg_var = false;
                    seg_array = false;
                    continue;
                }
                "=" if depth == 0 => seg_default = true,
                "..." if depth == 0 => seg_var = true,
                ".." if depth == 0 && self.text(k + 1) == "." => seg_var = true,
                "." if depth == 0 && self.text(k + 1) == "." && self.text(k + 2) == "." => seg_var = true,
                _ => {}
            }
            any = true;
        }
        if any {
            count += 1;
            if seg_default {
                defaults += 1;
            }
            names.extend(seg_name.take());
            // Groovy: a last parameter `T...` or `T[]` takes variable arguments.
            varargs = seg_var || seg_array;
        }
        let types = self.param_types(open + 1, close);
        (count, count - defaults, varargs, names, types)
    }

    /// Method/constructor whose `(` is at `paren`.
    fn method(&mut self, class: usize, paren: usize, is_static: bool, ctor_name: Option<&str>, line_start: usize) {
        let raw = self.text(paren - 1).to_string();
        let name = match ctor_name {
            Some(_) => "<init>".to_string(),
            None => {
                let t = &self.t[paren - 1];
                if t.kind == Kind::Str {
                    string_value(&t.text)
                } else {
                    raw
                }
            }
        };
        self.i = paren;
        let mut annotations = self.take_annotations("method");
        let (params, min_params, varargs, param_names, param_types) = self.params();
        annotations.extend(self.param_annotations(paren, self.i - 1));
        self.m.methods.push(Method {
            class,
            name,
            params,
            min_params,
            varargs,
            line: line_start,
            last_line: line_start,
            is_static,
            synthetic: false,
            has_body: false,
            locals: param_names,
            param_types,
            result: if ctor_name.is_some() { None } else { crate::receivers::result(&self.t, paren) },
            tokens: (paren, paren),
            annotations,
        });
        let method = self.m.methods.len() - 1;
        // throws / default (annotation members)
        self.skip_nl_if_brace();
        if is_ident(self.cur()) && self.text(self.i) == "throws" {
            self.i += 1;
            loop {
                self.skip_nl();
                if self.ty().is_none() {
                    break;
                }
                if !self.eat(",") {
                    break;
                }
            }
        }
        if is_ident(self.cur()) && self.text(self.i) == "default" {
            self.i += 1;
            self.suppress += 1;
            self.expression(Ctx { class, method: Some(method), closures: 0 });
            self.suppress -= 1;
        }
        self.skip_nl_if_brace();
        if self.at("{") {
            let ctx = Ctx { class, method: Some(method), closures: 0 };
            self.m.methods[method].has_body = true;
            self.block(ctx);
            self.m.methods[method].last_line = self.prev_line();
            self.m.methods[method].tokens.1 = self.i;
        } else {
            self.m.methods[method].last_line = self.prev_line();
        }
    }

    fn skip_nl_if_brace(&mut self) {
        let k = self.next_sig(self.i);
        if self.op_at(k, "{") || self.text(k) == "throws" {
            self.i = k;
        }
    }

    fn member(&mut self, class: usize, _record: bool) {
        let start = self.i;
        if self.at("{") {
            // instance initializer
            let ctx = Ctx { class, method: None, closures: 0 };
            self.block(ctx);
            return;
        }
        if is_ident(self.cur()) && self.text(self.i) == "static" && self.op_at(self.next_sig(self.i + 1), "{") {
            // static initializer: <clinit> has no position in the Groovy AST
            self.i = self.next_sig(self.i + 1);
            self.suppress += 1;
            let ctx = Ctx { class, method: None, closures: 0 };
            self.block(ctx);
            self.suppress -= 1;
            return;
        }
        let decl_line = self.line(self.first_code(start));
        self.pending_annotations.clear();
        let (st, any) = self.modifiers();
        if self.type_decl(Some(class), decl_line) {
            return;
        }
        // Constructor: ClassName(…) / compact record constructor `ClassName {`.
        let cname = self.m.classes[class].name.clone();
        if is_ident(self.cur()) && self.text(self.i) == cname && self.op_at(self.i + 1, "(") {
            let paren = self.i + 1;
            let mark = self.i;
            self.i = mark;
            self.method(class, paren, st, Some(&cname), decl_line);
            return;
        }
        if let Some(paren) = self.method_head(true) {
            let _ = any;
            self.method(class, paren, st, None, decl_line);
            return;
        }
        // Field / property: [type] name [= expr] {, name [= expr]}
        let ctx = Ctx { class, method: None, closures: 0 };
        let save = self.i;
        if is_ident(self.cur()) {
            let s = self.i;
            let has_type = self.ty().is_some() && is_ident(self.cur());
            // the type written before the first name holds for them all
            let mut field_ty: Option<String> = None;
            if !has_type {
                self.i = s;
            }
            loop {
                if !is_ident(self.cur()) {
                    break;
                }
                let name = self.text(self.i).to_string();
                let uses = self.take_annotations(&format!("field:{name}"));
                self.m.classes[class].annotations.extend(uses);
                if let Some(ty) = crate::receivers::field_type(&self.t, save, self.i) {
                    field_ty = Some(ty);
                }
                if let Some(ty) = field_ty.clone().filter(|_| has_type) {
                    self.m.classes[class].field_types.push((name.clone(), ty));
                }
                self.m.classes[class].fields.push(name);
                self.i += 1;
                if self.eat("=") {
                    self.skip_nl();
                    self.postfix_or_expression(ctx, true);
                }
                if !self.eat(",") {
                    break;
                }
                self.skip_nl();
            }
        }
        if self.i == save {
            self.i += 1;
        }
    }

    /// First non-newline token at or after `k`.
    fn first_code(&self, k: usize) -> usize {
        self.next_sig(k)
    }

    // ------------------------------------------------------------------ statements

    fn block(&mut self, ctx: Ctx) {
        let depth = std::mem::replace(&mut self.paren_depth, 0);
        let formed = std::mem::replace(&mut self.formed_command, false);
        self.block_body(ctx);
        self.paren_depth = depth;
        self.formed_command = formed;
    }

    fn block_body(&mut self, ctx: Ctx) {
        // at `{`
        self.i += 1;
        loop {
            self.skip_sep();
            if self.i >= self.t.len() {
                return;
            }
            if self.at("}") {
                self.i += 1;
                return;
            }
            let before = self.i;
            self.statement(ctx);
            if self.i == before {
                self.i += 1;
            }
        }
    }

    fn body(&mut self, ctx: Ctx) {
        self.skip_nl();
        if self.at("{") {
            self.block(ctx);
        } else {
            self.statement(ctx);
        }
    }

    fn paren_expr(&mut self, ctx: Ctx) {
        self.skip_nl();
        if self.at("(") {
            self.i += 1;
            self.skip_nl();
            // Parrot `expressionInPar` may be a command expression (`if( msg.contains "x" )`)
            let (save, calls, classes) = (self.i, self.m.calls.len(), self.m.classes.len());
            self.last_member = None;
            let lhs = self.unary(ctx);
            if lhs.as_ref().is_some_and(|l| !l.callable && l.name.is_some() || self.last_member.is_some()) && self.command_start() {
                self.command(ctx, lhs.unwrap());
                self.binary_rest(ctx);
            } else if self.m.classes.len() == classes {
                self.i = save;
                self.m.calls.truncate(calls);
                self.expression(ctx);
            } else {
                self.binary_rest(ctx);
            }
            self.skip_nl();
            self.eat(")");
        }
    }

    fn statement(&mut self, ctx: Ctx) {
        self.skip_sep();
        let Some(t) = self.cur() else { return };
        if t.kind == Kind::Op && t.text == "}" {
            return;
        }
        // Label `name:` (Spock blocks, loop labels).
        if t.kind == Kind::Ident && self.op_at(self.i + 1, ":") && !STATEMENT_KEYWORDS.contains(&t.text.as_str()) {
            self.i += 2;
            // a label may carry a description string
            return;
        }
        if t.kind == Kind::Op && t.text == "{" {
            // `{ -> …}` / `{ a, b -> …}` is a closure expression; any other `{` a block.
            if self.closure_has_params(self.i) || self.closure_used_as_value(self.i) {
                self.expression_statement(ctx);
            } else {
                self.block(ctx);
            }
            return;
        }
        let word = if t.kind == Kind::Ident { t.text.clone() } else { String::new() };
        match word.as_str() {
            "if" => {
                self.i += 1;
                self.paren_expr(ctx);
                self.body(ctx);
                let k = self.next_sig(self.i);
                let k2 = if self.op_at(k, ";") { self.next_sig(k + 1) } else { k };
                if self.text(k2) == "else" && self.t[k2].kind == Kind::Ident {
                    self.i = k2 + 1;
                    self.body(ctx);
                }
                return;
            }
            "while" => {
                self.i += 1;
                self.paren_expr(ctx);
                self.body(ctx);
                return;
            }
            "do" => {
                self.i += 1;
                self.body(ctx);
                self.skip_sep();
                if self.at("while") {
                    self.i += 1;
                    self.paren_expr(ctx);
                }
                return;
            }
            "for" => {
                self.i += 1;
                self.skip_nl();
                if self.at("(") {
                    self.for_control(ctx);
                }
                self.body(ctx);
                return;
            }
            "switch" => {
                let k = self.i;
                self.i += 1;
                self.switch_statement(ctx, k);
                return;
            }
            "try" => {
                self.i += 1;
                self.skip_nl();
                if self.at("(") {
                    // resources
                    self.i += 1;
                    loop {
                        self.skip_sep();
                        if self.at(")") || self.i >= self.t.len() {
                            self.i += 1;
                            break;
                        }
                        let b = self.i;
                        self.local_or_expression(ctx);
                        if self.i == b {
                            self.i += 1;
                        }
                    }
                }
                self.body(ctx);
                loop {
                    let k = self.next_sig(self.i);
                    match self.text(k) {
                        "catch" => {
                            self.i = k + 1;
                            self.skip_nl();
                            if self.at("(") {
                                let open = self.i;
                                self.suppress += 1;
                                self.skip_group();
                                self.suppress -= 1;
                                for n in self.param_list_names(open + 1, self.i - 1) {
                                    self.declare_local(ctx, &n);
                                }
                            }
                            self.body(ctx);
                        }
                        "finally" => {
                            self.i = k + 1;
                            self.body(ctx);
                        }
                        _ => break,
                    }
                }
                return;
            }
            "return" | "throw" | "assert" | "yield" if word != "yield" || self.switch_depth > 0 => {
                self.i += 1;
                if !self.nl() && !self.at(";") && !self.at("}") {
                    // `assert a(x) or(y)` may be a command chain
                    self.postfix_or_expression(ctx, word == "assert");
                    if word == "assert" && (self.at(":") || self.at(",")) {
                        self.i += 1;
                        self.expression(ctx);
                    }
                }
                return;
            }
            "break" | "continue" => {
                self.i += 1;
                if is_ident(self.cur()) {
                    self.i += 1;
                }
                return;
            }
            "synchronized" if self.op_at(self.next_sig(self.i + 1), "(") => {
                self.i += 1;
                self.paren_expr(ctx);
                self.body(ctx);
                return;
            }
            "class" | "interface" | "enum" | "trait" | "record" if is_ident(self.tok(self.i + 1)) && self.type_declaration_at(self.i) => {
                // local type
                let line = self.line(self.i);
                self.type_decl(Some(ctx.class), line);
                return;
            }
            _ => {}
        }
        self.local_or_expression(ctx);
    }

    fn for_control(&mut self, ctx: Ctx) {
        // at `(`
        self.i += 1;
        // `for (x in y)` / `for (T x : y)` / classic
        let mut k = self.i;
        let mut depth = 0;
        let mut kind = "classic";
        while k < self.t.len() {
            let t = &self.t[k];
            match t.text.as_str() {
                "(" | "[" | "{" if t.kind == Kind::Op => depth += 1,
                ")" | "]" | "}" if t.kind == Kind::Op => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                "in" if depth == 0 && t.kind == Kind::Ident => {
                    kind = "in";
                    break;
                }
                ":" if depth == 0 && t.kind == Kind::Op => {
                    kind = "in";
                    break;
                }
                ";" if depth == 0 => break,
                _ => {}
            }
            k += 1;
        }
        if kind == "in" {
            for n in self.param_list_names(self.i, k) {
                self.declare_local(ctx, &n);
            }
            self.i = k + 1;
            self.skip_nl();
            self.expression(ctx);
            self.skip_nl();
            self.eat(")");
            return;
        }
        loop {
            self.skip_nl();
            if self.at(")") {
                self.i += 1;
                return;
            }
            if self.i >= self.t.len() {
                return;
            }
            if self.eat(";") || self.eat(",") {
                continue;
            }
            let b = self.i;
            self.local_or_expression(ctx);
            if self.i == b {
                self.i += 1;
            }
        }
    }

    /// `switch (…) {…}` at `switch_tok`; with arrow cases Groovy makes it a closure called
    /// in place (`call` at the `switch`).
    fn switch_statement(&mut self, ctx: Ctx, switch_tok: usize) {
        // with arrow cases the whole switch, its condition too, is the closure Groovy
        // calls in place
        let arrows_ahead = self.switch_has_arrows();
        let first_call = self.m.calls.len();
        self.paren_expr(if arrows_ahead { Ctx { closures: ctx.closures + 1, ..ctx } } else { ctx });
        self.skip_nl();
        if self.at("{") {
            self.switch_depth += 1;
            let arrows = self.switch_body(ctx);
            self.switch_depth -= 1;
            if arrows && self.suppress == 0 {
                let t = self.t[switch_tok].clone();
                self.m.calls.insert(first_call, Call { class: ctx.class, method: ctx.method, kind: "method", name: "call".into(), receiver: Receiver::Expr,
                    args: Some(0), line: t.line, column: t.column, closure_depth: ctx.closures, start: t.start, end: t.end, fixed: true,
                    enum_constant: self.enum_args > 0, path: None, closures: None, arg_types: None, value: false, reason: None });
            }
        }
    }

    /// Whether the switch whose condition starts at the cursor has `case …->` arrows in its body.
    fn switch_has_arrows(&self) -> bool {
        let mut k = self.i;
        let mut depth = 0i32;
        let mut body = None;
        while k < self.t.len() {
            match self.t[k].text.as_str() {
                "(" | "[" => depth += 1,
                ")" | "]" => depth -= 1,
                "{" if depth == 0 => {
                    body = Some(k);
                    break;
                }
                _ => {}
            }
            k += 1;
        }
        let Some(open) = body else { return false };
        let mut depth = 0i32;
        for t in &self.t[open..] {
            match t.text.as_str() {
                "{" | "(" | "[" => depth += 1,
                "}" | ")" | "]" => {
                    depth -= 1;
                    if depth == 0 {
                        return false;
                    }
                }
                "->" if depth == 1 => return true,
                _ => {}
            }
        }
        false
    }

    fn switch_body(&mut self, ctx: Ctx) -> bool {
        let mut arrows = false;
        self.i += 1; // {
        loop {
            self.skip_sep();
            if self.i >= self.t.len() {
                return arrows;
            }
            if self.at("}") {
                self.i += 1;
                return arrows;
            }
            if is_ident(self.cur()) && (self.text(self.i) == "case" || self.text(self.i) == "default") {
                let is_case = self.text(self.i) == "case";
                self.i += 1;
                if is_case {
                    loop {
                        self.expression_no_colon(ctx);
                        if !self.eat(",") {
                            break;
                        }
                    }
                }
                if self.eat("->") {
                    arrows = true;
                    // Groovy compiles an arrow case body as a closure.
                    let inner = Ctx { closures: ctx.closures + 1, ..ctx };
                    self.skip_nl();
                    if self.at("{") {
                        self.block(inner);
                    } else {
                        self.statement(inner);
                    }
                } else {
                    self.eat(":");
                }
                continue;
            }
            let b = self.i;
            self.statement(ctx);
            if self.i == b {
                self.i += 1;
            }
        }
    }

    fn expression_no_colon(&mut self, ctx: Ctx) {
        // case label expressions: stop at `:` / `->` / `,`
        self.no_colon += 1;
        self.expression(ctx);
        self.no_colon -= 1;
    }

    /// Local variable declaration (Parrot rules) or expression statement.
    fn local_or_expression(&mut self, ctx: Ctx) {
        let save = self.i;
        // modifiers / def / var / final
        let mut decl = false;
        loop {
            self.local_annotations(ctx);
            // A modifier is followed by more of the declaration (`def var = 1`: `var` is the name).
            // any modifier (`public static final long IM = 1` in a script)
            if is_ident(self.cur()) && (matches!(self.text(self.i), "def" | "var") || MODIFIERS.contains(&self.text(self.i)))
                && (is_ident(self.tok(self.i + 1)) || self.op_at(self.i + 1, "(") || self.op_at(self.i + 1, "@"))
            {
                decl = true;
                self.i += 1;
            } else {
                break;
            }
        }
        if decl && self.at("(") {
            // def (a, b) = expr
            let open = self.i;
            self.skip_group();
            for n in self.param_list_names(open + 1, self.i - 1) {
                self.declare_local(ctx, &n);
            }
            if self.eat("=") {
                self.skip_nl();
                // the initializer may be a command expression (`shell.evaluate '''…'''`)
                self.postfix_or_expression(ctx, true);
            }
            return;
        }
        if !decl && self.is_declaration() || decl && is_ident(self.cur()) && (is_ident(self.tok(self.next_after_type())) || true) {
            // Type? name [= expr] {, name [= expr]}
            let s = self.i;
            let t = self.ty();
            if !(t.is_some() && is_ident(self.cur())) {
                self.i = s; // `def x` (no type)
            }
            if is_ident(self.cur()) {
                loop {
                    if !is_ident(self.cur()) {
                        break;
                    }
                    let name = self.text(self.i).to_string();
                    self.declare_local(ctx, &name);
                    self.i += 1;
                    if self.eat("=") {
                        self.skip_nl();
                        // Parrot: a variable initializer may be a command expression.
                        self.postfix_or_expression(ctx, true);
                    }
                    if !self.at(",") {
                        break;
                    }
                    self.i += 1;
                    self.skip_nl();
                }
                return;
            }
            self.i = save;
        }
        self.i = save;
        self.expression_statement(ctx);
    }

    fn next_after_type(&self) -> usize {
        let mut k = self.i;
        if !is_ident(self.tok(k)) {
            return k;
        }
        k += 1;
        while self.op_at(k, ".") && is_ident(self.tok(k + 1)) {
            k += 2;
        }
        k
    }

    /// `Type name …` at `self.i` is a declaration (Parrot isInvalidLocalVariableDeclaration
    /// negated, plus the shape `type ident`).
    fn is_declaration(&self) -> bool {
        let k0 = self.i;
        if !is_ident(self.tok(k0)) {
            return false;
        }
        let first = self.text(k0);
        if STATEMENT_KEYWORDS.contains(&first) || matches!(first, "new" | "this" | "super" | "true" | "false" | "null" | "in" | "as" | "instanceof") {
            return false;
        }
        // Walk the type: a.b.C<…>[]
        let mut k = k0 + 1;
        let mut dotted = false;
        while self.op_at(k, ".") && is_ident(self.tok(k + 1)) {
            k += 2;
            dotted = true;
        }
        let generic = self.op_at(k, "<");
        let array = self.op_at(k, "[") && self.op_at(k + 1, "]");
        if generic {
            // find the closing >
            let mut depth = 0;
            while k < self.t.len() {
                match self.text(k) {
                    "<" => depth += 1,
                    ">" => {
                        depth -= 1;
                        if depth == 0 {
                            k += 1;
                            break;
                        }
                    }
                    "(" | ")" | "{" | "}" | ";" | "=" => return false,
                    _ => {}
                }
                if self.t[k].kind == Kind::Newline {
                    return false;
                }
                k += 1;
            }
        }
        while self.op_at(k, "[") && self.op_at(k + 1, "]") {
            k += 2;
        }
        if !is_ident(self.tok(k)) || self.t[k].line != self.t[k0].line && false {
            return false;
        }
        let name_tok = k;
        if matches!(self.text(name_tok), "in" | "instanceof" | "as") {
            return false;
        }
        // Parrot: a lower-case simple type `a b` without `=` after is a command expression.
        let type_tok = if dotted { k - 1 } else { k0 };
        let third = self.text(name_tok + 1);
        let type_text = self.text(type_tok);
        let lower = type_text.chars().next().is_some_and(|c| c.is_lowercase());
        let builtin = PRIMITIVES.contains(&type_text) || MODIFIERS.contains(&type_text);
        if !builtin && lower && !(third == "=" || generic || array) {
            return false;
        }
        // `Type name` must end the declarator: `=`, `,`, newline, `;`, `}`, `)` (`for (T x : y)`
        // is read by `for_control`; `a b: c` is a command with a named argument)
        let after = self.tok(name_tok + 1);
        match after {
            None => true,
            Some(t) if t.kind == Kind::Newline => true,
            Some(t) => matches!(t.text.as_str(), "=" | "," | ";" | "}" | ")") && t.kind != Kind::Str,
        }
    }

    fn expression_statement(&mut self, ctx: Ctx) {
        let e = self.postfix_or_expression(ctx, true);
        let _ = e;
    }

    // ------------------------------------------------------------------ expressions

    fn record_call(&mut self, ctx: Ctx, kind: &'static str, name: String, receiver: Receiver, args: Option<usize>, start_tok: usize, name_tok: usize) -> Option<usize> {
        if self.suppress > 0 {
            return None;
        }
        let (line, column, start) = self.t.get(start_tok).map(|t| (t.line, t.column, t.start)).unwrap_or((0, 0, 0));
        let (s, e) = self.t.get(name_tok).map(|t| (t.start, t.end)).unwrap_or((start, start));
        self.m.calls.push(Call {
            class: ctx.class,
            method: ctx.method,
            kind,
            name,
            receiver,
            args,
            line,
            column,
            closure_depth: ctx.closures,
            start: s,
            end: e,
            fixed: false,
            enum_constant: self.enum_args > 0,
            path: None, closures: None, arg_types: None, value: false, reason: None,
        });
        Some(self.m.calls.len() - 1)
    }

    /// The path ended: its last call takes the position of the path start.
    fn end_path(&mut self, e: &Ex) {
        if let (Some(p), Some(t)) = (e.pending.filter(|&p| !self.m.calls[p].fixed), self.t.get(e.start)) {
            let (line, column) = (t.line, t.column);
            self.m.calls[p].line = line;
            self.m.calls[p].column = column;
        }
    }

    fn expression(&mut self, ctx: Ctx) {
        self.postfix_or_expression(ctx, false);
    }

    /// Full expression; at statement level a command expression is allowed.
    fn postfix_or_expression(&mut self, ctx: Ctx, statement: bool) {
        let outer = std::mem::replace(&mut self.statement_level, false);
        self.statement_head = statement;
        let lhs = self.unary(ctx);
        self.statement_head = false;
        self.statement_level = statement;
        let Some(lhs) = lhs else { return };
        if statement && !lhs.callable && self.command_start() {
            self.command(ctx, lhs);
        } else if lhs.callable && self.command_args_depth == 0
            && (is_ident(self.cur()) && !matches!(self.text(self.i), "in" | "instanceof" | "as" | "else" | "catch" | "finally") && !STATEMENT_KEYWORDS.contains(&self.text(self.i))
                || self.cur().is_some_and(|t| matches!(t.kind, Kind::Str | Kind::Num)))
        {
            // `a.f() name args`: the command chain continues after a call.
            self.command_chain(ctx, &lhs, false);
        }
        self.binary_rest(ctx);
        self.statement_level = outer;
    }

    /// After a statement head name: whitespace, then `(…)`/`[…]`/`*name`, then a `,` on the line.
    fn command_group_ahead(&self) -> bool {
        let k = self.i;
        let Some(t) = self.tok(k) else { return false };
        if t.kind != Kind::Op || !matches!(t.text.as_str(), "(" | "[" | "*") || self.t[k - 1].end == t.start {
            return false;
        }
        if t.text == "*" {
            // `*name` (no blank after the star) and a `,` later on the line
            if !is_ident(self.tok(k + 1)) || self.t[k + 1].start != t.end {
                return false;
            }
        }
        let mut depth = 0i32;
        let mut j = k;
        while j < self.t.len() {
            let x = &self.t[j];
            if x.kind == Kind::Newline && depth == 0 {
                return false;
            }
            match x.text.as_str() {
                "(" | "[" | "{" if x.kind == Kind::Op => depth += 1,
                ")" | "]" | "}" if x.kind == Kind::Op => {
                    depth -= 1;
                    if depth < 0 {
                        return false;
                    }
                }
                "," if x.kind == Kind::Op && depth == 0 => return true,
                _ => {}
            }
            if depth == 0 && t.text != "*" && j > k {
                return self.op_at(j + 1, ",");
            }
            j += 1;
        }
        false
    }

    /// The next token (same line) can start a command argument.
    fn command_start(&self) -> bool {
        let Some(t) = self.cur() else { return false };
        if self.command_open && t.kind == Kind::Op && matches!(t.text.as_str(), "(" | "[" | "*") {
            return true;
        }
        match t.kind {
            Kind::Ident => !matches!(t.text.as_str(), "in" | "instanceof" | "as" | "else" | "catch" | "finally"),
            Kind::Num | Kind::Str => true,
            // `~/regex/` (bitwise negation of a pattern)
            Kind::Op => {
                (t.text == "~" && self.tok(self.i + 1).is_some_and(|n| n.kind == Kind::Str))
                    || (t.text == "!" && !matches!(self.text(self.i + 1), "in" | "instanceof"))
            }
            Kind::Newline => false,
        }
    }

    /// `head arg, arg [name [args]]…`
    fn command(&mut self, ctx: Ctx, head: Ex) {
        self.formed_command = true;
        self.command_open = false;
        let args_start = self.i;
        let member = self.last_member.clone();
        let args = self.command_args(ctx);
        // a spread argument makes the count unknown (`bridgedClasses *xs, 'x'`)
        let args_count = (!std::mem::take(&mut self.command_spread)).then_some(args);
        self.last_member = member;
        let (recv, name) = match &head.name {
            Some(n) => (Receiver::Implicit, n.clone()),
            None => (Receiver::Expr, String::new()),
        };
        if head.name.is_some() {
            self.record_call(ctx, "method", name, recv, args_count, head.start, head.start);
        } else if let Some((kind, name, recv, name_tok)) = self.last_member.clone().filter(|m| m.3 + 1 == args_start) {
            // `a.b c` → a.b(c)
            self.record_call(ctx, kind, name, recv, args_count, head.start, name_tok);
        } else if self.last_dynamic.is_some_and(|k| k + 1 == args_start) || self.t.get(head.start).is_some_and(|t| t.kind == Kind::Str && args_start == head.start + 1) {
            // `obj."$m" arg` / `"name" arg`: a call of the named (or dynamic) method
            let t = self.t[head.start].clone();
            if t.kind == Kind::Str && !t.interpolated && args_start == head.start + 1 {
                self.record_call(ctx, "method", string_value(&t.text), Receiver::Implicit, args_count, head.start, head.start);
            }
        } else {
            // `expr arg` on any other expression (`x['a'] f(…)`, `new X() y`) → expr.call(arg)
            self.record_call(ctx, "method", "call".into(), Receiver::Expr, args_count, head.start, head.start);
        }
        self.command_chain(ctx, &head, true);
    }

    /// Chain of `name [args]` pairs after a command argument list or a call.
    /// The last link takes the path start, except after a call (`a(x) or(y)`) when the
    /// link has parentheses: then it keeps its name position like the other links.
    fn command_chain(&mut self, ctx: Ctx, head: &Ex, end_at_start: bool) {
        let enclosing_link = self.link_args;
        let mut last = None;
        let mut last_paren = false;
        self.chain_property_end = false;
        loop {
            if self.nl() {
                break;
            }
            let Some(tok) = self.cur().cloned() else { break };
            let name = match tok.kind {
                Kind::Ident => {
                    if matches!(tok.text.as_str(), "in" | "instanceof" | "as" | "else" | "catch" | "finally") || STATEMENT_KEYWORDS.contains(&tok.text.as_str()) {
                        break;
                    }
                    Some(tok.text.clone())
                }
                // Parrot `commandPrimary` is also a literal, the method
                // its value names
                Kind::Str | Kind::Num => literal_name(&tok),
                _ => break,
            };
            let name_tok = self.i;
            self.i += 1;
            self.chain_property_end = false;
            // Chain links are positioned at their method name; the last one ends the path.
            if self.at("(") {
                let n = self.args_with_link(ctx, Some(name_tok + 1));
                last = name.and_then(|name| self.record_call(ctx, "method", name, Receiver::Expr, n, name_tok, name_tok)).or(last);
                last_paren = true;
            } else if self.command_start() {
                let n = self.command_args(ctx);
                let n_count = (!std::mem::take(&mut self.command_spread)).then_some(n);
                last = name.and_then(|name| self.record_call(ctx, "method", name, Receiver::Expr, n_count, name_tok, name_tok)).or(last);
                last_paren = false;
            } else if self.at("{") {
                self.closure(ctx);
                last = name.and_then(|name| self.record_call(ctx, "method", name, Receiver::Expr, Some(1), name_tok, name_tok)).or(last);
                last_paren = false;
            } else {
                // property: the call before it no longer ends the path
                last = None;
                self.chain_property_end = true;
            }
            // further selectors on the result; after a property link they start at its name
            // (`cube move [topLayer]() {}`)
            let calls = self.m.calls.len();
            let start = if self.chain_property_end { name_tok } else { head.start };
            self.selectors(ctx, Ex { start, recv: Receiver::Expr, name: None, callable: true, pending: None });
            if self.m.calls.len() > calls {
                self.chain_property_end = false;
            }
        }
        let _ = last_paren;
        // A chain directly in a link's arguments takes the position of that link's `(`.
        let start = if end_at_start { head.start } else { enclosing_link.unwrap_or(head.start) };
        self.end_path(&Ex { start, recv: Receiver::Expr, name: None, callable: true, pending: last });
    }

    fn command_args(&mut self, ctx: Ctx) -> usize {
        // Inside command arguments a call is not the head of another command chain.
        self.command_args_depth += 1;
        let count = self.command_args_inner(ctx);
        self.command_args_depth -= 1;
        count
    }

    fn command_args_inner(&mut self, ctx: Ctx) -> usize {
        let mut count = 0;
        let mut named = false;
        loop {
            if (is_ident(self.cur()) || self.cur().is_some_and(|t| t.kind == Kind::Str || t.kind == Kind::Num)) && self.op_at(self.i + 1, ":") {
                self.i += 2;
                self.skip_nl();
                self.expression(ctx);
                if !named {
                    count += 1;
                    named = true;
                }
            } else {
                if self.at("*") && !self.op_at(self.i + 1, ".") {
                    self.command_spread = true;
                }
                self.expression(ctx);
                count += 1;
            }
            if !self.eat(",") {
                break;
            }
            self.skip_nl();
        }
        count
    }

    fn binary_rest(&mut self, ctx: Ctx) {
        loop {
            // Line-continuing operators may start the next line.
            let k = self.next_sig(self.i);
            let op = self.tok(k).filter(|t| t.kind == Kind::Op || (t.kind == Kind::Ident && matches!(t.text.as_str(), "in" | "instanceof" | "as")));
            let Some(op) = op.cloned() else { return };
            // Operators that cannot start an expression continue it on the next line; inside
            // parentheses or brackets every binary operator does (newlines are ignored).
            let inside = self.paren_depth > 0 && op.kind == Kind::Op && matches!(op.text.as_str(), "+" | "-" | "*" | "/" | "<" | "<<");
            let continuing = inside
                || op.kind == Kind::Op
                && !matches!(op.text.as_str(), "+" | "-" | "++" | "--" | "!" | "~" | "*" | "(" | "[" | "{" | "/" | "<" | "}" | ")" | "]" | ";" | "," | "->" | ":" | "@" | ".")
                || op.kind == Kind::Ident && matches!(op.text.as_str(), "in" | "instanceof" | "as");
            if k != self.i && !continuing {
                return;
            }
            let text = op.text.as_str();
            match text {
                "?" => {
                    self.i = k + 1;
                    self.skip_nl();
                    self.expression_no_colon(ctx);
                    let c = self.next_sig(self.i);
                    if self.op_at(c, ":") {
                        self.i = c + 1;
                        self.skip_nl();
                        self.unary(ctx);
                    }
                }
                ":" if self.no_colon > 0 => return,
                "as" | "instanceof" => {
                    self.i = k + 1;
                    self.ty();
                }
                "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=" | ">>>=" | "**=" | "?=" if self.statement_level => {
                    // The right side of an assignment statement may be a command expression.
                    self.i = k + 1;
                    self.skip_nl();
                    self.statement_level = false;
                    self.postfix_or_expression(ctx, true);
                    return;
                }
                "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=" | ">>>=" | "**=" | "?=" | "?:" | "&&" | "||"
                | "==" | "!=" | "===" | "!==" | "<=>" | "<" | ">" | "<=" | ">=" | "==~" | "=~" | "+" | "-" | "*" | "/" | "%" | "**" | "&"
                | "|" | "^" | "<<" | ".." | "..<" | "in" => {
                    self.i = k + 1;
                    // `>>`, `>>>` lexed as single `>`s
                    while text == ">" && self.at(">") {
                        self.i += 1;
                    }
                    if (text == "!" || text == "!") && false {}
                    self.skip_nl();
                    self.unary(ctx);
                }
                "!" if matches!(self.text(k + 1), "in" | "instanceof") => {
                    self.i = k + 2;
                    self.skip_nl();
                    if self.text(k + 1) == "instanceof" {
                        self.ty();
                    } else {
                        self.unary(ctx);
                    }
                }
                _ => return,
            }
        }
    }

    fn unary(&mut self, ctx: Ctx) -> Option<Ex> {
        let t = self.cur()?.clone();
        if t.kind == Kind::Op {
            match t.text.as_str() {
                "+" | "-" | "!" | "~" | "++" | "--" | "*" | "**" => {
                    self.i += 1;
                    self.skip_nl();
                    self.unary(ctx);
                    return Some(Ex { start: self.i, recv: Receiver::Expr, name: None, callable: true, pending: None });
                }
                "(" => {
                    // cast `(Type) expr` or lambda `(a, b) -> …` or parenthesized expression
                    if let Some(e) = self.cast_or_lambda(ctx) {
                        return Some(e);
                    }
                }
                _ => {}
            }
        }
        let start = self.i;
        let p = self.primary(ctx)?;
        Some(self.selectors(ctx, Ex { start, ..p }))
    }

    fn cast_or_lambda(&mut self, ctx: Ctx) -> Option<Ex> {
        let open = self.i;
        let save = self.i;
        self.skip_group();
        let close = self.i;
        // lambda
        if self.op_at(self.next_sig(close), "->") && self.t[close].line == self.line(self.next_sig(close)) {
            for n in self.param_list_names(open + 1, close - 1) {
                self.declare_local(ctx, &n);
            }
            self.i = self.next_sig(close) + 1;
            self.skip_nl();
            let inner = Ctx { closures: ctx.closures + 1, ..ctx };
            if self.at("{") {
                self.block(inner);
            } else {
                self.expression(inner);
            }
            return Some(Ex { start: open, recv: Receiver::Expr, name: None, callable: true, pending: None });
        }
        // cast: `(Type)` followed by an operand start (not an operator)
        let is_type = {
            let mut k = open + 1;
            let mut ok = is_ident(self.tok(k));
            while ok && k < close - 1 {
                let t = &self.t[k];
                ok = t.kind == Kind::Ident || matches!(t.text.as_str(), "." | "<" | ">" | "[" | "]" | "?" | ",");
                k += 1;
            }
            // the simple name (last segment of a qualified type) is capitalized, or a primitive
            let mut last = open + 1;
            while self.op_at(last + 1, ".") && is_ident(self.tok(last + 2)) {
                last += 2;
            }
            ok && (self.text(last).chars().next().is_some_and(|c| c.is_uppercase()) || PRIMITIVES.contains(&self.text(open + 1)))
        };
        let next = self.tok(close);
        let operand = next.is_some_and(|t| match t.kind {
            Kind::Ident | Kind::Num | Kind::Str => !matches!(t.text.as_str(), "in" | "instanceof" | "as"),
            Kind::Op => matches!(t.text.as_str(), "(" | "[" | "{" | "!" | "~"),
            Kind::Newline => false,
        });
        if is_type && operand {
            self.i = close;
            self.unary(ctx);
            return Some(Ex { start: open, recv: Receiver::Expr, name: None, callable: true, pending: None });
        }
        self.i = save;
        None
    }

    fn primary(&mut self, ctx: Ctx) -> Option<Ex> {
        let t = self.cur()?.clone();
        let start = self.i;
        match t.kind {
            Kind::Num => {
                self.i += 1;
                Some(Ex { start, recv: Receiver::Expr, name: None, callable: false, pending: None })
            }
            Kind::Str => {
                self.i += 1;
                for part in t.parts.clone() {
                    self.sub_expression(ctx, part);
                }
                // `"name" {…}`: the same with a closure argument.
                if self.at("{") {
                    let open = self.i;
                    let n = self.trailing_closures(ctx, Some(0));
                    let pending = if t.interpolated { None } else { self.record_call(ctx, "method", string_value(&t.text), Receiver::Implicit, n, open, start) };
                    return Some(Ex { start, recv: Receiver::Expr, name: None, callable: true, pending });
                }
                // `"name"(…)`: a call of the method the string names (dynamic: not a site).
                if self.at("(") {
                    let open = self.i;
                    let n = self.args(ctx);
                    let n = self.trailing_closures(ctx, n);
                    let pending = if t.interpolated { None } else { self.record_call(ctx, "method", string_value(&t.text), Receiver::Implicit, n, open, start) };
                    return Some(Ex { start, recv: Receiver::Expr, name: None, callable: true, pending });
                }
                Some(Ex { start, recv: Receiver::Expr, name: None, callable: false, pending: None })
            }
            Kind::Newline => None,
            Kind::Op => match t.text.as_str() {
                "(" => {
                    // A parenthesized call takes the position of the parenthesis (Parrot
                    // configures the enclosed expression with the parExpression span).
                    self.i += 1;
                    self.skip_nl();
                    self.paren_depth += 1;
                    // a parenthesized expression may be a command
                    // expression (Parrot `expressionInPar`): `(el x).f()`, `(a.b 0 c())`
                    let depth = std::mem::replace(&mut self.command_args_depth, 0);
                    let formed_outside = std::mem::replace(&mut self.formed_command, false);
                    let inner = self.unary(ctx);
                    let calls_before = self.m.calls.len();
                    let mut commanded = false;
                    if let Some(lhs) = inner.clone() {
                        if !lhs.callable && self.command_start() {
                            self.command(ctx, lhs);
                            commanded = true;
                        } else if lhs.callable
                            && (is_ident(self.cur()) && !matches!(self.text(self.i), "in" | "instanceof" | "as" | "else" | "catch" | "finally") && !STATEMENT_KEYWORDS.contains(&self.text(self.i))
                                || self.cur().is_some_and(|t| matches!(t.kind, Kind::Str | Kind::Num)))
                        {
                            self.command_chain(ctx, &lhs, false);
                            commanded = true;
                        }
                    }
                    self.command_args_depth = depth;
                    self.formed_command = formed_outside;
                    let k = self.next_sig(self.i);
                    let mut pending = None;
                    if self.op_at(k, ")") {
                        // the outermost call of a command takes the parenthesis position
                        pending = if commanded {
                            // a chain ending with a property is a property expression
                            (self.m.calls.len() > calls_before && !self.chain_property_end).then(|| self.m.calls.len() - 1)
                        } else {
                            inner.as_ref().and_then(|e| e.pending)
                        };
                        if let (Some(p), Some(t)) = (pending, self.t.get(start)) {
                            let (line, column) = (t.line, t.column);
                            self.m.calls[p].line = line;
                            self.m.calls[p].column = column;
                        }
                    } else {
                        self.binary_rest(ctx);
                    }
                    self.paren_depth -= 1;
                    self.skip_nl();
                    let closed = self.at(")");
                    self.eat(")");
                    // `(x).m()`: Groovy keeps no node for the parentheses, the variable is the
                    // receiver (callable: not the head of a command)
                    let variable = match &inner {
                        Some(Ex { recv: Receiver::Var(v), name: Some(n), callable: false, .. }) if !commanded && closed && v == n && self.i == k + 1 => Some(v.clone()),
                        _ => None,
                    };
                    if let Some(v) = variable {
                        return Some(Ex { start, recv: Receiver::Var(v.clone()), name: Some(v), callable: true, pending: None });
                    }
                    Some(Ex { start, recv: Receiver::Expr, name: None, callable: false, pending })
                }
                "[" => {
                    self.list_or_map(ctx);
                    Some(Ex { start, recv: Receiver::Expr, name: None, callable: false, pending: None })
                }
                "{" => {
                    self.closure(ctx);
                    Some(Ex { start, recv: Receiver::Expr, name: None, callable: false, pending: None })
                }
                "@" => {
                    self.annotations();
                    self.primary(ctx)
                }
                _ => None,
            },
            Kind::Ident => {
                let w = t.text.clone();
                match w.as_str() {
                    "new" => Some(self.creator(ctx)),
                    "this" | "super" => {
                        self.i += 1;
                        if self.at("(") {
                            // constructor call this(…) / super(…)
                            let n = self.args(ctx);
                            let kind = if w == "this" { "this_ctor" } else { "super_ctor" };
                            self.record_call(ctx, kind, w.clone(), Receiver::New, n, start, start);
                            return Some(Ex { start, recv: Receiver::Expr, name: None, callable: true, pending: None });
                        }
                        let recv = if w == "this" { Receiver::This } else { Receiver::Super };
                        Some(Ex { start, recv, name: None, callable: false, pending: None })
                    }
                    "switch" if self.op_at(self.next_sig(self.i + 1), "(") => {
                        let k = self.i;
                        self.i += 1;
                        self.switch_statement(ctx, k);
                        Some(Ex { start, recv: Receiver::Expr, name: None, callable: false, pending: None })
                    }
                    "true" | "false" | "null" => {
                        self.i += 1;
                        Some(Ex { start, recv: Receiver::Expr, name: None, callable: false, pending: None })
                    }
                    _ if PRIMITIVES.contains(&w.as_str()) && (self.op_at(self.i + 1, ".") || self.op_at(self.i + 1, "[")) => {
                        self.i += 1;
                        while self.at("[") && self.op_at(self.i + 1, "]") {
                            self.i += 2;
                        }
                        Some(Ex { start, recv: Receiver::Expr, name: None, callable: false, pending: None })
                    }
                    _ if self.op_at(self.i + 1, "->") => {
                        // single-parameter lambda `x -> …`
                        let name = w.clone();
                        self.declare_local(ctx, &name);
                        self.i += 2;
                        self.skip_nl();
                        let inner = Ctx { closures: ctx.closures + 1, ..ctx };
                        if self.at("{") {
                            self.block(inner);
                        } else {
                            self.expression(inner);
                        }
                        Some(Ex { start, recv: Receiver::Expr, name: None, callable: true, pending: None })
                    }
                    _ if self.op_at(self.i + 1, "<") && self.generic_type_literal(self.i + 1) => {
                        // `Action<? super X>` as a value: a class literal
                        self.i += 1;
                        self.skip_generics();
                        Some(Ex { start, recv: Receiver::Expr, name: None, callable: false, pending: None })
                    }
                    _ => {
                        self.i += 1;
                        // `name (x), y` / `name [:], y` / `name *xs, y` at the start of a
                        // statement are command expressions (the group is the first argument)
                        if std::mem::take(&mut self.statement_head) && self.command_group_ahead() {
                            self.command_open = true;
                            return Some(Ex { start, recv: Receiver::Var(w.clone()), name: Some(w), callable: false, pending: None });
                        }
                        // implicit-this call: name(…) / name {…} (same line)
                        if self.at("(") {
                            let open = self.i;
                            let n = self.args(ctx);
                            let mut n = n;
                            n = self.trailing_closures(ctx, n);
                            let pending = self.record_call(ctx, "method", w.clone(), Receiver::Implicit, n, open, start);
                            let pending = self.fix_closure_position(pending, true);
                            return Some(Ex { start, recv: Receiver::Expr, name: None, callable: true, pending });
                        }
                        if self.at("{") {
                            let open = self.i;
                            let n = self.trailing_closures(ctx, Some(0));
                            let pending = self.record_call(ctx, "method", w.clone(), Receiver::Implicit, n, open, start);
                            return Some(Ex { start, recv: Receiver::Expr, name: None, callable: true, pending });
                        }
                        Some(Ex { start, recv: Receiver::Var(w.clone()), name: Some(w), callable: false, pending: None })
                    }
                }
            }
        }
    }

    /// `<…>` at `k` closes before `)`, `,`, `]` or `.`: a parameterized type used as a value.
    fn generic_type_literal(&self, k: usize) -> bool {
        let mut depth = 0;
        let mut j = k;
        while j < self.t.len() {
            let t = &self.t[j];
            match t.text.as_str() {
                "<" => depth += 1,
                ">" => {
                    depth -= 1;
                    if depth == 0 {
                        // `CacheBuilder<K, V>` / `.newBuilder()` on the next line
                        return self.tok(j + 1).is_some_and(|n| n.kind == Kind::Op && matches!(n.text.as_str(), ")" | "," | "]" | "."))
                            || self.op_at(self.next_sig(j + 1), ".");
                    }
                }
                "?" | "," | "." | "[" | "]" | "&" => {}
                _ if t.kind == Kind::Ident => {}
                _ => return false,
            }
            j += 1;
        }
        false
    }

    fn trailing_closures(&mut self, ctx: Ctx, mut n: Option<usize>) -> Option<usize> {
        let mut first = None;
        while self.at("{") {
            first.get_or_insert(self.i);
            self.closure(ctx);
            n = n.map(|v| v + 1);
        }
        // Nested closures set it too: the value is this call's first appended closure.
        self.last_closure = first;
        n
    }

    /// `f(args) {closure}` inside a path: the call is positioned at the appended closure
    /// (its last argument list); ending the path it takes the path start.
    fn fix_closure_position(&mut self, call: Option<usize>, had_parens: bool) -> Option<usize> {
        if let (Some(c), Some(k), true) = (call, self.last_closure, had_parens) {
            let (line, column) = (self.t[k].line, self.t[k].column);
            self.m.calls[c].line = line;
            self.m.calls[c].column = column;
        }
        call
    }

    /// Parrot `pathElement: nls closureOrLambdaExpression`: a closure
    /// after newlines (not `;`) continues the path; positioned at the first newline (or
    /// comment) token while the path goes on.
    fn newline_closure(&mut self, ctx: Ctx, e: Ex, member: Option<(&'static str, Option<String>, Receiver, usize)>, entry: usize, open: usize) -> Ex {
        let nl = self.i;
        self.i = open;
        let n = self.trailing_closures(ctx, Some(0));
        let count = n.unwrap_or(0);
        let called = |pending| Ex { start: e.start, recv: Receiver::Expr, name: None, callable: true, pending };
        if let Some((kind, name, recv, name_tok)) = member {
            // `a.b {…}`
            let pending = name.and_then(|name| self.record_call(ctx, kind, name, recv, n, nl, name_tok));
            return called(pending);
        }
        if let (Receiver::Var(v), Some(_), None) = (&e.recv, &e.name, e.pending) {
            // `name {…}` (also `(name) {…}`): an implicit-this call
            let pending = self.record_call(ctx, "method", v.clone(), Receiver::Implicit, n, nl, e.start);
            return called(pending);
        }
        if e.callable {
            // `f(…) {…}`: one more argument of the call
            if let Some(p) = e.pending {
                let call = &mut self.m.calls[p];
                call.args = call.args.map(|a| a + count);
                if !call.fixed {
                    call.line = self.t[nl].line;
                    call.column = self.t[nl].column;
                }
            }
            return Ex { start: e.start, ..e };
        }
        let t = &self.t[e.start];
        if entry == e.start + 1 && t.kind == Kind::Str {
            // `"name" {…}`: the method the string names (dynamic when interpolated)
            let pending = if t.interpolated { None } else { self.record_call(ctx, "method", string_value(&t.text), Receiver::Implicit, n, nl, e.start) };
            return called(pending);
        }
        if e.recv == Receiver::This && e.name.is_none() && entry == e.start + 1 {
            let pending = self.record_call(ctx, "method", "this".into(), Receiver::Implicit, n, nl, e.start);
            return called(pending);
        }
        // any other value: `value.call({…})`
        let pending = self.record_call(ctx, "method", "call".into(), Receiver::Expr, n, nl, nl);
        called(pending)
    }

    fn sub_expression(&mut self, ctx: Ctx, mut tokens: Vec<Token>) {
        // `${expr}` is an expression; `${stmts}` / `${-> …}` a closure called in place.
        let open = if tokens.first().is_some_and(|t| t.kind == Kind::Op && t.text == "${") { Some(tokens.remove(0)) } else { None };
        let mut ctx = ctx;
        let lazy = tokens.iter().find(|t| t.kind != Kind::Newline).is_some_and(|t| t.kind == Kind::Op && t.text == "->");
        if lazy {
            // `${-> …}`: a closure GString evaluates lazily, no call in place.
            ctx = Ctx { closures: ctx.closures + 1, ..ctx };
            let k = tokens.iter().position(|t| t.text == "->").unwrap();
            tokens.drain(..=k);
        } else if let Some(open) = &open {
            if !single_expression(&tokens) {
                ctx = Ctx { closures: ctx.closures + 1, ..ctx };
                // `${ w -> … }` is a closure value (a parameter list before `->`), not a
                // closure called in place
                let params = tokens.iter().position(|t| t.kind == Kind::Op && t.text == "->").is_some_and(|k| {
                    tokens[..k].iter().all(|t| t.kind == Kind::Ident || t.text == "," || t.kind == Kind::Newline)
                });
                if self.suppress == 0 && !params {
                    let class = ctx.class;
                    self.m.calls.push(Call { class, method: ctx.method, kind: "method", name: "call".into(), receiver: Receiver::Implicit,
                        args: Some(0), line: open.line, column: open.column + 1, closure_depth: ctx.closures - 1, start: open.start, end: open.end, fixed: true, enum_constant: self.enum_args > 0, path: None, closures: None, arg_types: None, value: false, reason: None });
                }
                // closure parameters `${ a -> … }`
                if let Some(k) = tokens.iter().position(|t| t.kind == Kind::Op && t.text == "->") {
                    if tokens[..k].iter().all(|t| t.kind == Kind::Ident || t.text == "," || t.kind == Kind::Newline) {
                        tokens.drain(..=k);
                    }
                }
            }
        }
        let saved_t = std::mem::replace(&mut self.t, tokens);
        let saved_i = self.i;
        self.i = 0;
        loop {
            self.skip_sep();
            if self.i >= self.t.len() {
                break;
            }
            let b = self.i;
            self.statement(ctx);
            if self.i == b {
                self.i += 1;
            }
        }
        self.t = saved_t;
        self.i = saved_i;
    }

    fn creator(&mut self, ctx: Ctx) -> Ex {
        let start = self.i;
        self.i += 1; // new
        self.annotations();
        let ty_tok = self.i;
        let ty = self.ty().unwrap_or_default();
        if self.at("<") {
            self.skip_generics();
        }
        let array_type = self.i > 0 && self.op_at(self.i - 1, "]");
        if array_type && self.at("{") {
            self.list_or_map_brace(ctx);
            return Ex { start, recv: Receiver::Expr, name: None, callable: false, pending: None };
        }
        if self.at("[") {
            // array creation `new T[n]` / `new T[] {…}`
            while self.at("[") {
                self.i += 1;
                self.skip_nl();
                if !self.at("]") {
                    self.expression(ctx);
                }
                self.skip_nl();
                self.eat("]");
            }
            if self.at("{") {
                self.list_or_map_brace(ctx);
            }
            return Ex { start, recv: Receiver::Expr, name: None, callable: false, pending: None };
        }
        let mut n = Some(0);
        // Parrot `creator: createdName nls arguments` (`new` / `File` / `("Foo")`)
        if self.op_at(self.next_sig(self.i), "(") {
            self.skip_nl();
        }
        if self.at("(") {
            n = self.args(ctx);
        }
        let call = self.record_call(ctx, "ctor", ty.clone(), Receiver::New, n, start, ty_tok);
        if let Some(c) = call {
            self.m.calls[c].fixed = true; // at `new`; only a parenthesis moves it
        }
        if self.at("{") {
            // `new X(…) {…}` constructs the anonymous class.
            let anon = self.anonymous(ctx.class);
            self.m.classes[anon].extends.push(ty);
            if let Some(c) = call {
                self.m.calls[c].name = self.m.classes[anon].qualified.clone();
            }
            // the methods of an anonymous class are code with positions even when it is
            // created in a static initializer (whose own calls are suppressed)
            let suppressed = std::mem::replace(&mut self.suppress, 0);
            self.class_body(anon, false, false);
            self.suppress = suppressed;
        }
        Ex { start, recv: Receiver::Expr, name: None, callable: false, pending: call }
    }

    fn list_or_map(&mut self, ctx: Ctx) {
        self.paren_depth += 1;
        self.list_or_map_items(ctx);
        self.paren_depth -= 1;
    }

    fn list_or_map_items(&mut self, ctx: Ctx) {
        // at `[`
        self.i += 1;
        loop {
            self.skip_nl();
            if self.at("]") || self.i >= self.t.len() {
                self.i += 1;
                return;
            }
            if self.at(":") {
                self.i += 1;
                continue; // [:]
            }
            if self.at(",") {
                self.i += 1;
                continue;
            }
            // map key `name:` / `"k":` / `(expr):`
            if (is_ident(self.cur()) || self.cur().is_some_and(|t| t.kind == Kind::Str || t.kind == Kind::Num)) && self.op_at(self.i + 1, ":") {
                let t = self.cur().unwrap().clone();
                self.i += 2;
                for part in t.parts {
                    self.sub_expression(ctx, part);
                }
                continue;
            }
            let b = self.i;
            self.no_colon += 1;
            self.expression(ctx);
            self.no_colon -= 1;
            if self.at(":") {
                self.i += 1;
            }
            if self.i == b {
                self.i += 1;
            }
        }
    }

    fn list_or_map_brace(&mut self, ctx: Ctx) {
        // `{a, b}` array initializer
        self.i += 1;
        loop {
            self.skip_nl();
            if self.at("}") || self.i >= self.t.len() {
                self.i += 1;
                return;
            }
            if self.eat(",") {
                continue;
            }
            let b = self.i;
            if self.at("{") {
                self.list_or_map_brace(ctx);
            } else {
                self.expression(ctx);
            }
            if self.i == b {
                self.i += 1;
            }
        }
    }

    /// Arguments in parentheses at `(`: count (named arguments collapse into one map;
    /// None with a spread argument).
    fn args(&mut self, ctx: Ctx) -> Option<usize> {
        self.args_with_link(ctx, None)
    }

    /// `link`: the `(` of the command-chain link these are the arguments of (a chain
    /// directly in them is positioned there).
    fn args_with_link(&mut self, ctx: Ctx, link: Option<usize>) -> Option<usize> {
        let depth = std::mem::replace(&mut self.command_args_depth, 0);
        let saved = std::mem::replace(&mut self.link_args, link);
        let formed = std::mem::replace(&mut self.formed_command, false);
        self.args_first_formed = false;
        let result = self.args_inner(ctx);
        self.command_args_depth = depth;
        self.link_args = saved;
        // the call is itself a command for Parrot when its single argument is one
        self.formed_command = formed || std::mem::take(&mut self.args_first_formed);
        result
    }

    fn args_inner(&mut self, ctx: Ctx) -> Option<usize> {
        self.paren_depth += 1;
        let result = self.args_list(ctx);
        self.paren_depth -= 1;
        result
    }

    fn args_list(&mut self, ctx: Ctx) -> Option<usize> {
        self.i += 1;
        let mut count = 0;
        let mut named = false;
        let mut spread = false;
        loop {
            self.skip_nl();
            if self.at(")") || self.i >= self.t.len() {
                self.i += 1;
                break;
            }
            if self.eat(",") {
                continue;
            }
            if (is_ident(self.cur()) || self.cur().is_some_and(|t| t.kind == Kind::Str || t.kind == Kind::Num)) && self.op_at(self.i + 1, ":") {
                let t = self.cur().unwrap().clone();
                self.i += 2;
                for part in t.parts {
                    self.sub_expression(ctx, part);
                }
                self.skip_nl();
                self.expression(ctx);
                if !named {
                    count += 1;
                    named = true;
                }
                continue;
            }
            // `*: map` spreads into the named-argument map
            if self.at("*") && self.op_at(self.i + 1, ":") {
                self.i += 2;
                self.skip_nl();
                self.expression(ctx);
                if !named {
                    count += 1;
                    named = true;
                }
                continue;
            }
            if self.at("*") && !self.op_at(self.i + 1, ")") {
                spread = true;
            }
            let b = self.i;
            self.no_colon += 1;
            if count == 0 && !named {
                // the first argument may be a command expression
                // (`f(el x)` is `f (el x)` for Parrot: a command with a parenthesized
                // argument, whose outermost call takes the position of the parenthesis)
                let open = (0..b).rev().map(|k| &self.t[k]).find(|t| t.kind != Kind::Newline).cloned();
                let calls_before = self.m.calls.len();
                self.formed_command = false;
                self.postfix_or_expression(ctx, true);
                let formed = self.formed_command;
                self.skip_nl();
                if formed && self.at(")") {
                    self.args_first_formed = true;
                    let outermost = (calls_before..self.m.calls.len()).min_by_key(|&c| (self.m.calls[c].start, std::cmp::Reverse(c)));
                    if let (Some(c), Some(open)) = (outermost, open.filter(|t| t.text == "(")) {
                        self.m.calls[c].line = open.line;
                        self.m.calls[c].column = open.column;
                    }
                }
            } else {
                self.expression(ctx);
            }
            self.no_colon -= 1;
            if self.at(":") {
                // `(key): value`: a computed named-argument key
                self.i += 1;
                self.skip_nl();
                self.expression(ctx);
                if !named {
                    count += 1;
                    named = true;
                }
                continue;
            }
            if self.i == b {
                self.i += 1;
            } else {
                count += 1;
            }
        }
        if spread {
            None
        } else {
            Some(count)
        }
    }

    /// The block at `k` is followed on its closing line by `as`, a selector or arguments:
    /// it is a closure value.
    fn closure_used_as_value(&self, k: usize) -> bool {
        let mut depth = 0;
        let mut j = k;
        while j < self.t.len() {
            let t = &self.t[j];
            if t.kind == Kind::Op && t.text == "{" {
                depth += 1;
            } else if t.kind == Kind::Op && t.text == "}" {
                depth -= 1;
                if depth == 0 {
                    return self.tok(j + 1).is_some_and(|n| {
                        n.line == t.line
                            && ((n.kind == Kind::Ident && n.text == "as") || (n.kind == Kind::Op && matches!(n.text.as_str(), "." | "?." | "*." | "(")))
                    });
                }
            }
            j += 1;
        }
        false
    }

    /// The `{` at `k` opens a closure with a parameter list (`->` before any statement).
    fn closure_has_params(&self, k: usize) -> bool {
        let mut j = k + 1;
        let mut depth = 0;
        while j < self.t.len() {
            let t = &self.t[j];
            if t.kind == Kind::Op {
                match t.text.as_str() {
                    "(" | "[" | "<" => depth += 1,
                    ")" | "]" | ">" => depth -= 1,
                    "->" if depth == 0 => return true,
                    "," | "." | "?" | "@" | "=" | "..." => {}
                    _ if depth == 0 => return false,
                    _ => {}
                }
            } else if (t.kind == Kind::Str || t.kind == Kind::Num) && depth == 0 {
                return false;
            }
            j += 1;
        }
        false
    }

    fn closure(&mut self, ctx: Ctx) {
        let depth = std::mem::replace(&mut self.paren_depth, 0);
        let formed = std::mem::replace(&mut self.formed_command, false);
        self.closure_body(ctx);
        self.paren_depth = depth;
        self.formed_command = formed;
    }

    fn closure_body(&mut self, ctx: Ctx) {
        // at `{`
        let inner = Ctx { closures: ctx.closures + 1, ..ctx };
        self.i += 1;
        // parameters before `->` at depth 0
        let mut k = self.i;
        let mut depth = 0;
        let mut params = false;
        while k < self.t.len() {
            let t = &self.t[k];
            if t.kind == Kind::Op {
                match t.text.as_str() {
                    // `(` only for annotation arguments (`@A(x) p`)
                    "(" if k >= 2 && self.op_at(k - 2, "@") => depth += 1,
                    "(" => break,
                    "[" | "<" => depth += 1,
                    ")" | "]" | ">" if depth > 0 => depth -= 1,
                    ")" | "]" | ">" => break,
                    "->" if depth == 0 => {
                        params = true;
                        break;
                    }
                    "," | "." | "?" | "@" | "=" | "-" => {}
                    "..." => {}
                    _ if depth == 0 => break,
                    _ => {}
                }
            } else if t.kind == Kind::Str && depth == 0 {
                break;
            } else if t.kind == Kind::Num && depth == 0 {
                break;
            }
            k += 1;
        }
        if params {
            for n in self.param_list_names(self.i, k) {
                self.declare_local(ctx, &n);
            }
            self.i = k + 1;
        }
        loop {
            self.skip_sep();
            if self.i >= self.t.len() {
                return;
            }
            if self.at("}") {
                self.i += 1;
                return;
            }
            let b = self.i;
            self.statement(inner);
            if self.i == b {
                self.i += 1;
            }
        }
    }

    fn selectors(&mut self, ctx: Ctx, mut e: Ex) -> Ex {
        let entry = self.i;
        // the member that ended the path so far: (kind, name, receiver, name token)
        let mut property: Option<(&'static str, Option<String>, Receiver, usize)> = None;
        let mut after_attribute = false;
        // `x++` ends the path expression
        let mut postfix = false;
        loop {
            let member = property.take();
            // `.member` may continue on the next line.
            let k = self.next_sig(self.i);
            let t = match self.tok(k) {
                Some(t) => t.clone(),
                None => {
                    self.end_path(&e);
                    return e;
                }
            };
            if k != self.i && !postfix && t.kind == Kind::Op && t.text == "{" {
                e = self.newline_closure(ctx, e, member, entry, k);
                continue;
            }
            let dot = t.kind == Kind::Op && matches!(t.text.as_str(), "." | "?." | "*." | ".@" | ".&" | "::");
            if dot {
                self.i = k + 1;
                self.skip_nl();
                if self.at("<") {
                    self.skip_generics();
                }
                if self.at("@") {
                    // `a*.@attr` / `a.@field`: attribute access, not a call
                    self.i += 1;
                    let name_tok = self.i;
                    let name = if is_ident(self.cur()) {
                        self.i += 1;
                        Some(self.text(name_tok).to_owned())
                    } else {
                        None
                    };
                    // with a closure after it Groovy calls the method of that name
                    let kind = match t.text.as_str() {
                        "?." => "safe",
                        "*." => "spread",
                        _ => "method",
                    };
                    let recv = match &e.recv {
                        Receiver::Var(v) if e.name.is_some() => Receiver::Var(v.clone()),
                        _ => Receiver::Expr,
                    };
                    if self.at("{") {
                        let open = self.i;
                        let n = self.trailing_closures(ctx, Some(0));
                        let pending = name.and_then(|name| self.record_call(ctx, kind, name, recv, n, open, name_tok));
                        e = Ex { start: e.start, recv: Receiver::Expr, name: None, callable: true, pending };
                        continue;
                    }
                    property = Some((kind, name, recv, name_tok));
                    e = Ex { start: e.start, recv: Receiver::Expr, name: None, callable: false, pending: None };
                    continue;
                }
                let name_tok = self.i;
                let Some(nt) = self.cur().cloned() else { return e };
                let name = match nt.kind {
                    Kind::Ident => Some(nt.text.clone()),
                    Kind::Str if !nt.interpolated => Some(string_value(&nt.text)),
                    Kind::Str => {
                        self.last_dynamic = Some(self.i);
                        None
                    }
                    _ => {
                        if nt.text == "(" {
                            // a.(expr)(): the name expression has its own sites, a call in it at the
                            // parenthesis as any parenthesized call
                            self.primary(ctx);
                        }
                        None
                    }
                };
                if nt.kind == Kind::Ident && nt.text == "new" && t.text == "." && is_ident(self.tok(self.i + 1)) {
                    // `outer.new Inner(…)`: inner-class creation; `map.new`
                    // followed by no type name is a property
                    let new_tok = self.i;
                    self.i += 1;
                    let ty_tok = self.i;
                    let ty = self.ty().unwrap_or_default();
                    // the enclosing instance is passed as the first constructor argument
                    let n = if self.at("(") { self.args(ctx) } else { Some(0) }.map(|n| n + 1);
                    // at the `.` after a plain name or `this` (`that.new Y()`), at the receiver for
                    // any other expression (`new Outer(…).new Inner()`), as Parrot positions them
                    let simple = e.name.is_some() || matches!(e.recv, Receiver::This) && !e.callable;
                    let at = if simple { new_tok - 1 } else { e.start };
                    if let Some(c) = self.record_call(ctx, "ctor", ty, Receiver::New, n, at, ty_tok) {
                        self.m.calls[c].fixed = true;
                    }
                    e = Ex { start: e.start, recv: Receiver::Expr, name: None, callable: false, pending: None };
                    continue;
                }
                if nt.kind == Kind::Ident || nt.kind == Kind::Str {
                    self.i += 1;
                    for part in nt.parts.clone() {
                        self.sub_expression(ctx, part);
                    }
                }
                if matches!(t.text.as_str(), ".&" | "::") {
                    e = Ex { start: e.start, recv: Receiver::Expr, name: None, callable: false, pending: None };
                    continue;
                }
                let kind = match t.text.as_str() {
                    "?." => "safe",
                    "*." => "spread",
                    _ => "method",
                };
                let recv = match &e.recv {
                    Receiver::This if e.name.is_none() && !e.callable => Receiver::This,
                    Receiver::Super if !e.callable => Receiver::Super,
                    Receiver::Var(v) if e.name.is_some() => Receiver::Var(v.clone()),
                    _ => Receiver::Expr,
                };
                if t.text == ".@" && !self.at("{") {
                    // `a.@field`: an attribute; with a closure after it the method of that name
                    property = Some((kind, name, recv, name_tok));
                    e = Ex { start: e.start, recv: Receiver::Expr, name: None, callable: false, pending: None };
                    // `a.@f()` is Groovy's `call` with implicit this
                    after_attribute = self.at("(");
                    continue;
                }
                if self.at("(") {
                    let open = self.i;
                    let n = self.args(ctx);
                    let n = self.trailing_closures(ctx, n);
                    let pending = name.and_then(|name| self.record_call(ctx, kind, name, recv, n, open, name_tok));
                    let pending = self.fix_closure_position(pending, true);
                    e = Ex { start: e.start, recv: Receiver::Expr, name: None, callable: true, pending };
                } else if self.at("{") {
                    let open = self.i;
                    let n = self.trailing_closures(ctx, Some(0));
                    let pending = name.and_then(|name| self.record_call(ctx, kind, name, recv, n, open, name_tok));
                    e = Ex { start: e.start, recv: Receiver::Expr, name: None, callable: true, pending };
                } else {
                    // property: remember it for a command expression `a.b c`
                    property = Some((kind, name.clone(), recv.clone(), name_tok));
                    self.last_member = name.map(|n| (kind, n, recv, name_tok));
                    e = Ex { start: e.start, recv: Receiver::Expr, name: None, callable: false, pending: None };
                }
                continue;
            }
            if k != self.i || self.command_open {
                // the group after a command head is its first argument
                self.end_path(&e);
                return e;
            }
            match t.text.as_str() {
                "(" if t.kind == Kind::Op => {
                    // expr(…) → expr.call(…)
                    let n = self.args(ctx);
                    let n = self.trailing_closures(ctx, n);
                    let recv = if std::mem::take(&mut after_attribute) { Receiver::Implicit } else { Receiver::Expr };
                    let pending = self.record_call(ctx, "method", "call".into(), recv, n, k, k);
                    e = Ex { start: e.start, recv: Receiver::Expr, name: None, callable: true, pending };
                }
                "[" | "?[" if t.kind == Kind::Op => {
                    self.i += 1;
                    loop {
                        self.skip_nl();
                        if self.at("]") || self.i >= self.t.len() {
                            self.i += 1;
                            break;
                        }
                        if self.eat(",") {
                            continue;
                        }
                        let b = self.i;
                        self.expression(ctx);
                        if self.i == b {
                            self.i += 1;
                        }
                    }
                    e = Ex { start: e.start, recv: Receiver::Expr, name: None, callable: false, pending: None };
                }
                "?" if self.op_at(k + 1, "[") && self.t[k].end == self.t[k + 1].start => {
                    self.i += 1;
                }
                "++" | "--" if t.kind == Kind::Op => {
                    self.i += 1;
                    postfix = true;
                }
                "{" if t.kind == Kind::Op && !postfix => {
                    // a closure after any other value continues the path as well
                    e = self.newline_closure(ctx, e, member, entry, k);
                }
                _ => {
                    self.end_path(&e);
                    return e;
                }
            }
        }
    }
}

// Fields declared after impl for clarity.
impl P {
    fn new(t: Vec<Token>, file_stem: String) -> Self {
        P { pending_annotations: Vec::new(), t, i: 0, m: Model::default(), anon: Vec::new(), file_stem, suppress: 0, no_colon: 0, switch_depth: 0, statement_head: false, command_open: false, command_spread: false, last_member: None, last_closure: None, enum_args: 0, statement_level: false, last_dynamic: None, command_args_depth: 0, link_args: None, paren_depth: 0, formed_command: false, args_first_formed: false, chain_property_end: false }
    }
}

/// `${…}` content that is one expression statement (else Parrot makes it a closure).
fn single_expression(tokens: &[Token]) -> bool {
    let code: Vec<&Token> = tokens.iter().filter(|t| t.kind != Kind::Newline).collect();
    let Some(first) = code.first() else { return true };
    let declaration = matches!(first.text.as_str(), "def" | "var" | "final") && code.get(1).is_some_and(|t| t.kind == Kind::Ident);
    if first.kind == Kind::Ident && (STATEMENT_KEYWORDS.contains(&first.text.as_str()) || declaration) {
        return false;
    }
    let mut depth = 0i32;
    for (k, t) in tokens.iter().enumerate() {
        if t.kind == Kind::Op {
            match t.text.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                ";" if depth == 0 && tokens[k + 1..].iter().any(|t| t.kind != Kind::Newline) => return false,
                "->" if depth == 0 => return false,
                _ => {}
            }
        }
    }
    true
}

/// The value of a string literal without interpolation: delimiters removed, escapes
/// (`\x`) resolved to the escaped character.
fn string_value(text: &str) -> String {
    let delims = ["\"\"\"", "'''", "\"", "'", "$/", "/"];
    let delim = delims.iter().find(|d| text.starts_with(**d)).copied().unwrap_or("");
    let close = if delim == "$/" { "/$" } else { delim };
    let inner = text.strip_prefix(delim).unwrap_or(text);
    let inner = inner.strip_suffix(close).unwrap_or(inner);
    let chars: Vec<char> = inner.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && delim != "/" && delim != "$/" {
            escape(&chars, &mut i, &mut out);
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// The escape at `chars[*i]` (a backslash) of a quoted string, as the Groovy lexer reads it.
fn escape(chars: &[char], i: &mut usize, out: &mut String) {
    *i += 1;
    let Some(&c) = chars.get(*i) else { return };
    *i += 1;
    match c {
        'n' => out.push('\n'),
        't' => out.push('\t'),
        'r' => out.push('\r'),
        'b' => out.push('\u{8}'),
        'f' => out.push('\u{c}'),
        'u' => {
            while chars.get(*i) == Some(&'u') {
                *i += 1;
            }
            let hex: String = chars.iter().skip(*i).take(4).collect();
            match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                Some(ch) if hex.len() == 4 => {
                    out.push(ch);
                    *i += 4;
                }
                _ => out.push('u'),
            }
        }
        '0'..='7' => {
            // up to three octal digits, the first at most 3 when there are three
            let mut value = c.to_digit(8).unwrap();
            let max = if c <= '3' { 2 } else { 1 };
            for _ in 0..max {
                match chars.get(*i).and_then(|d| d.to_digit(8)) {
                    Some(d) => {
                        value = value * 8 + d;
                        *i += 1;
                    }
                    None => break,
                }
            }
            out.extend(char::from_u32(value));
        }
        x => out.push(x),
    }
}

/// The method name Groovy gives a literal command-chain link (Parrot `commandPrimary`): the
/// text of the literal's value.
fn literal_name(t: &Token) -> Option<String> {
    match t.kind {
        Kind::Str if !t.interpolated => Some(string_value(&t.text)),
        Kind::Str => gstring_text(&t.text),
        Kind::Num => number_text(&t.text),
        _ => None,
    }
}

/// A GString's text as Groovy keeps it (`GStringExpression.getText`): a variable value is
/// `$name`, a property path `${a.b}`; any other value is not reproduced (None).
fn gstring_text(text: &str) -> Option<String> {
    let (open, close) = if text.starts_with("\"\"\"") {
        ("\"\"\"", "\"\"\"")
    } else if text.starts_with("$/") {
        ("$/", "/$")
    } else if text.starts_with('"') {
        ("\"", "\"")
    } else {
        return None;
    };
    let inner = text.strip_prefix(open)?.strip_suffix(close)?;
    let chars: Vec<char> = inner.chars().collect();
    let ident_start = |c: char| c.is_alphabetic() || c == '_';
    let ident_part = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && open != "$/" {
            escape(&chars, &mut i, &mut out);
            continue;
        }
        if open == "$/" && c == '$' && matches!(chars.get(i + 1), Some('$') | Some('/')) {
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c != '$' {
            out.push(c);
            i += 1;
            continue;
        }
        let path = if chars.get(i + 1) == Some(&'{') {
            let mut depth = 0;
            let mut j = i + 1;
            while j < chars.len() {
                match chars[j] {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            let expr: String = chars.get(i + 2..j)?.iter().collect();
            i = j + 1;
            expr.trim().to_owned()
        } else if chars.get(i + 1).is_some_and(|&c| ident_start(c)) {
            let mut j = i + 1;
            while j < chars.len() && ident_part(chars[j]) {
                j += 1;
            }
            while chars.get(j) == Some(&'.') && chars.get(j + 1).is_some_and(|&c| ident_start(c)) {
                j += 1;
                while j < chars.len() && ident_part(chars[j]) {
                    j += 1;
                }
            }
            let path: String = chars[i + 1..j].iter().collect();
            i = j;
            path
        } else {
            out.push(c);
            i += 1;
            continue;
        };
        let segments: Vec<&str> = path.split('.').collect();
        if !segments.iter().all(|s| s.chars().next().is_some_and(ident_start) && s.chars().all(ident_part)) {
            return None;
        }
        if segments.len() == 1 {
            out.push('$');
            out.push_str(&path);
        } else {
            out.push_str(&format!("${{{path}}}"));
        }
    }
    Some(out)
}

/// A number literal's value as Java prints it (`BigInteger`, `BigDecimal`, `Double`/`Float`
/// `toString`).
fn number_text(text: &str) -> Option<String> {
    let lower: String = text.chars().filter(|&c| c != '_').collect::<String>().to_ascii_lowercase();
    let radix = if lower.starts_with("0x") {
        16
    } else if lower.starts_with("0b") {
        2
    } else {
        10
    };
    let last = lower.chars().last()?;
    let integer_suffix = matches!(last, 'l' | 'i' | 'g');
    let float_suffix = radix == 10 && matches!(last, 'd' | 'f');
    let body = if integer_suffix || float_suffix { &lower[..lower.len() - 1] } else { &lower[..] };
    if radix != 10 {
        return u128::from_str_radix(&body[2..], radix).ok().map(|v| v.to_string());
    }
    if float_suffix {
        return if last == 'f' { body.parse::<f32>().ok().map(|v| java_float(format!("{v:e}"), v as f64)) } else { body.parse::<f64>().ok().map(|v| java_float(format!("{v:e}"), v)) };
    }
    if body.contains('.') || body.contains('e') {
        return big_decimal(body);
    }
    if body.len() > 1 && body.starts_with('0') {
        return u128::from_str_radix(&body[1..], 8).ok().map(|v| v.to_string());
    }
    let digits = body.trim_start_matches('0');
    Some(if digits.is_empty() { "0".into() } else { digits.into() })
}

/// `Double.toString` / `Float.toString` from the shortest digits (`{:e}`).
fn java_float(shortest: String, value: f64) -> String {
    if value == 0.0 {
        return "0.0".into();
    }
    let (mantissa, exponent) = shortest.split_once('e').unwrap_or((&shortest, "0"));
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    if (1e-3..1e7).contains(&value.abs()) {
        if exponent >= 0 {
            let point = exponent as usize + 1;
            let padded = format!("{digits:0<point$}");
            let (int, frac) = padded.split_at(point);
            return format!("{int}.{}", if frac.is_empty() { "0" } else { frac });
        }
        return format!("0.{}{digits}", "0".repeat((-exponent - 1) as usize));
    }
    let rest = if digits.len() > 1 { &digits[1..] } else { "0" };
    format!("{}.{rest}E{exponent}", &digits[..1])
}

/// `BigDecimal.toString` of a decimal literal.
fn big_decimal(body: &str) -> Option<String> {
    let (mantissa, exponent) = match body.split_once('e') {
        Some((m, e)) => (m, e.parse::<i64>().ok()?),
        None => (body, 0),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{int}{frac}");
    let coefficient = digits.trim_start_matches('0');
    let coefficient = if coefficient.is_empty() { "0" } else { coefficient };
    let n = coefficient.len() as i64;
    let scale = frac.len() as i64 - exponent;
    let adjusted = -scale + (n - 1);
    if scale == 0 {
        return Some(coefficient.into());
    }
    if scale > 0 && adjusted >= -6 {
        return Some(if n > scale {
            format!("{}.{}", &coefficient[..(n - scale) as usize], &coefficient[(n - scale) as usize..])
        } else {
            format!("0.{}{coefficient}", "0".repeat((scale - n) as usize))
        });
    }
    let mut out = coefficient[..1].to_string();
    if n > 1 {
        out.push('.');
        out.push_str(&coefficient[1..]);
    }
    out.push('E');
    if adjusted >= 0 {
        out.push('+');
    }
    out.push_str(&adjusted.to_string());
    Some(out)
}

pub fn analyze(source: &str, file_stem: &str) -> Model {
    let mut p = P::new(tokenize(source), file_stem.to_string());
    p.file();
    crate::receivers::receivers(&p.t, &mut p.m);
    p.m
}

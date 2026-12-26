// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Zig 0.16 source analyzed as the
//! compiler does — a port of `lib/std/zig/tokenizer.zig` and `lib/std/zig/Parse.zig` — down to
//! the facts the graph uses (`crate::model`). Every Parse.zig `fail` is a syntax error; its
//! `warn`s (style diagnostics that still build a tree) are not.

use crate::model::{Call, Container, Decl, Func, Import, Model, Param, TypeDecl};
use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};

// ---- tokens ----------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum T {
    Invalid,
    InvalidPeriodAsterisks,
    Identifier,
    StringLiteral,
    MultilineStringLiteralLine,
    CharLiteral,
    Eof,
    Builtin,
    Bang,
    Pipe,
    PipePipe,
    PipeEqual,
    Equal,
    EqualEqual,
    EqualAngleBracketRight,
    BangEqual,
    LParen,
    RParen,
    Semicolon,
    Percent,
    PercentEqual,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Period,
    PeriodAsterisk,
    Ellipsis2,
    Ellipsis3,
    Caret,
    CaretEqual,
    Plus,
    PlusPlus,
    PlusEqual,
    PlusPercent,
    PlusPercentEqual,
    PlusPipe,
    PlusPipeEqual,
    Minus,
    MinusEqual,
    MinusPercent,
    MinusPercentEqual,
    MinusPipe,
    MinusPipeEqual,
    Asterisk,
    AsteriskEqual,
    AsteriskAsterisk,
    AsteriskPercent,
    AsteriskPercentEqual,
    AsteriskPipe,
    AsteriskPipeEqual,
    Arrow,
    Colon,
    Slash,
    SlashEqual,
    Comma,
    Ampersand,
    AmpersandEqual,
    QuestionMark,
    AngleBracketLeft,
    AngleBracketLeftEqual,
    AngleBracketAngleBracketLeft,
    AngleBracketAngleBracketLeftEqual,
    AngleBracketAngleBracketLeftPipe,
    AngleBracketAngleBracketLeftPipeEqual,
    AngleBracketRight,
    AngleBracketRightEqual,
    AngleBracketAngleBracketRight,
    AngleBracketAngleBracketRightEqual,
    Tilde,
    NumberLiteral,
    DocComment,
    ContainerDocComment,
    KwAddrspace,
    KwAlign,
    KwAllowzero,
    KwAnd,
    KwAnyframe,
    KwAnytype,
    KwAsm,
    KwBreak,
    KwCallconv,
    KwCatch,
    KwComptime,
    KwConst,
    KwContinue,
    KwDefer,
    KwElse,
    KwEnum,
    KwErrdefer,
    KwError,
    KwExport,
    KwExtern,
    KwFn,
    KwFor,
    KwIf,
    KwInline,
    KwNoalias,
    KwNoinline,
    KwNosuspend,
    KwOpaque,
    KwOr,
    KwOrelse,
    KwPacked,
    KwPub,
    KwResume,
    KwReturn,
    KwLinksection,
    KwStruct,
    KwSuspend,
    KwSwitch,
    KwTest,
    KwThreadlocal,
    KwTry,
    KwUnion,
    KwUnreachable,
    KwVar,
    KwVolatile,
    KwWhile,
}

fn keyword(s: &[u8]) -> Option<T> {
    Some(match s {
        b"addrspace" => T::KwAddrspace,
        b"align" => T::KwAlign,
        b"allowzero" => T::KwAllowzero,
        b"and" => T::KwAnd,
        b"anyframe" => T::KwAnyframe,
        b"anytype" => T::KwAnytype,
        b"asm" => T::KwAsm,
        b"break" => T::KwBreak,
        b"callconv" => T::KwCallconv,
        b"catch" => T::KwCatch,
        b"comptime" => T::KwComptime,
        b"const" => T::KwConst,
        b"continue" => T::KwContinue,
        b"defer" => T::KwDefer,
        b"else" => T::KwElse,
        b"enum" => T::KwEnum,
        b"errdefer" => T::KwErrdefer,
        b"error" => T::KwError,
        b"export" => T::KwExport,
        b"extern" => T::KwExtern,
        b"fn" => T::KwFn,
        b"for" => T::KwFor,
        b"if" => T::KwIf,
        b"inline" => T::KwInline,
        b"noalias" => T::KwNoalias,
        b"noinline" => T::KwNoinline,
        b"nosuspend" => T::KwNosuspend,
        b"opaque" => T::KwOpaque,
        b"or" => T::KwOr,
        b"orelse" => T::KwOrelse,
        b"packed" => T::KwPacked,
        b"pub" => T::KwPub,
        b"resume" => T::KwResume,
        b"return" => T::KwReturn,
        b"linksection" => T::KwLinksection,
        b"struct" => T::KwStruct,
        b"suspend" => T::KwSuspend,
        b"switch" => T::KwSwitch,
        b"test" => T::KwTest,
        b"threadlocal" => T::KwThreadlocal,
        b"try" => T::KwTry,
        b"union" => T::KwUnion,
        b"unreachable" => T::KwUnreachable,
        b"var" => T::KwVar,
        b"volatile" => T::KwVolatile,
        b"while" => T::KwWhile,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct Tok {
    pub tag: T,
    pub start: usize,
    pub end: usize,
}

/// `tokenizer.zig` `next()` over the whole buffer (a NUL ends the buffer as in Zig).
pub fn tokenize(src: &[u8]) -> Vec<Tok> {
    let b = src;
    let at = |i: usize| -> u8 { b.get(i).copied().unwrap_or(0) };
    let len = b.len();
    let mut out = Vec::new();
    let mut i = if b.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
    'tokens: loop {
        let mut start = i;
        let tag;
        // start state
        loop {
            let c = at(i);
            match c {
                0 if i >= len => {
                    out.push(Tok { tag: T::Eof, start: i, end: i });
                    return out;
                }
                b' ' | b'\n' | b'\t' | b'\r' => {
                    i += 1;
                    start = i;
                    continue;
                }
                _ => break,
            }
        }
        let c = at(i);
        macro_rules! one {
            ($t:expr) => {{
                i += 1;
                $t
            }};
        }
        macro_rules! eq_or {
            ($eq:expr, $plain:expr) => {{
                if at(i + 1) == b'=' {
                    i += 2;
                    $eq
                } else {
                    i += 1;
                    $plain
                }
            }};
        }
        tag = match c {
            b'"' => {
                i = string_end(b, i, b'"');
                if i == usize::MAX {
                    out.push(Tok { tag: T::Invalid, start, end: start });
                    return out;
                }
                T::StringLiteral
            }
            b'\'' => {
                i = string_end(b, i, b'\'');
                if i == usize::MAX {
                    out.push(Tok { tag: T::Invalid, start, end: start });
                    return out;
                }
                T::CharLiteral
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                i += 1;
                while matches!(at(i), b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'0'..=b'9') {
                    i += 1;
                }
                keyword(&b[start..i]).unwrap_or(T::Identifier)
            }
            b'@' => match at(i + 1) {
                b'"' => {
                    i = string_end(b, i + 1, b'"');
                    if i == usize::MAX {
                        out.push(Tok { tag: T::Invalid, start, end: start });
                        return out;
                    }
                    T::Identifier
                }
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                    i += 2;
                    while matches!(at(i), b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'0'..=b'9') {
                        i += 1;
                    }
                    T::Builtin
                }
                _ => {
                    out.push(Tok { tag: T::Invalid, start, end: start });
                    return out;
                }
            },
            b'=' => match at(i + 1) {
                b'=' => {
                    i += 2;
                    T::EqualEqual
                }
                b'>' => {
                    i += 2;
                    T::EqualAngleBracketRight
                }
                _ => one!(T::Equal),
            },
            b'!' => eq_or!(T::BangEqual, T::Bang),
            b'|' => match at(i + 1) {
                b'=' => {
                    i += 2;
                    T::PipeEqual
                }
                b'|' => {
                    i += 2;
                    T::PipePipe
                }
                _ => one!(T::Pipe),
            },
            b'(' => one!(T::LParen),
            b')' => one!(T::RParen),
            b'[' => one!(T::LBracket),
            b']' => one!(T::RBracket),
            b';' => one!(T::Semicolon),
            b',' => one!(T::Comma),
            b'?' => one!(T::QuestionMark),
            b':' => one!(T::Colon),
            b'{' => one!(T::LBrace),
            b'}' => one!(T::RBrace),
            b'~' => one!(T::Tilde),
            b'%' => eq_or!(T::PercentEqual, T::Percent),
            b'^' => eq_or!(T::CaretEqual, T::Caret),
            b'&' => eq_or!(T::AmpersandEqual, T::Ampersand),
            b'*' => match at(i + 1) {
                b'=' => {
                    i += 2;
                    T::AsteriskEqual
                }
                b'*' => {
                    i += 2;
                    T::AsteriskAsterisk
                }
                b'%' => {
                    i += 1;
                    eq_or!(T::AsteriskPercentEqual, T::AsteriskPercent)
                }
                b'|' => {
                    i += 1;
                    eq_or!(T::AsteriskPipeEqual, T::AsteriskPipe)
                }
                _ => one!(T::Asterisk),
            },
            b'+' => match at(i + 1) {
                b'=' => {
                    i += 2;
                    T::PlusEqual
                }
                b'+' => {
                    i += 2;
                    T::PlusPlus
                }
                b'%' => {
                    i += 1;
                    eq_or!(T::PlusPercentEqual, T::PlusPercent)
                }
                b'|' => {
                    i += 1;
                    eq_or!(T::PlusPipeEqual, T::PlusPipe)
                }
                _ => one!(T::Plus),
            },
            b'-' => match at(i + 1) {
                b'>' => {
                    i += 2;
                    T::Arrow
                }
                b'=' => {
                    i += 2;
                    T::MinusEqual
                }
                b'%' => {
                    i += 1;
                    eq_or!(T::MinusPercentEqual, T::MinusPercent)
                }
                b'|' => {
                    i += 1;
                    eq_or!(T::MinusPipeEqual, T::MinusPipe)
                }
                _ => one!(T::Minus),
            },
            b'<' => match at(i + 1) {
                b'<' => match at(i + 2) {
                    b'=' => {
                        i += 3;
                        T::AngleBracketAngleBracketLeftEqual
                    }
                    b'|' => {
                        if at(i + 3) == b'=' {
                            i += 4;
                            T::AngleBracketAngleBracketLeftPipeEqual
                        } else {
                            i += 3;
                            T::AngleBracketAngleBracketLeftPipe
                        }
                    }
                    _ => {
                        i += 2;
                        T::AngleBracketAngleBracketLeft
                    }
                },
                b'=' => {
                    i += 2;
                    T::AngleBracketLeftEqual
                }
                _ => one!(T::AngleBracketLeft),
            },
            b'>' => match at(i + 1) {
                b'>' => {
                    if at(i + 2) == b'=' {
                        i += 3;
                        T::AngleBracketAngleBracketRightEqual
                    } else {
                        i += 2;
                        T::AngleBracketAngleBracketRight
                    }
                }
                b'=' => {
                    i += 2;
                    T::AngleBracketRightEqual
                }
                _ => one!(T::AngleBracketRight),
            },
            b'.' => match at(i + 1) {
                b'.' => {
                    if at(i + 2) == b'.' {
                        i += 3;
                        T::Ellipsis3
                    } else {
                        i += 2;
                        T::Ellipsis2
                    }
                }
                b'*' => {
                    if at(i + 2) == b'*' {
                        i += 2;
                        T::InvalidPeriodAsterisks
                    } else {
                        i += 2;
                        T::PeriodAsterisk
                    }
                }
                _ => one!(T::Period),
            },
            b'\\' => {
                if at(i + 1) != b'\\' {
                    out.push(Tok { tag: T::Invalid, start, end: start });
                    return out;
                }
                i += 2;
                while i < len && b[i] != b'\n' {
                    i += 1;
                }
                // the line ends before `\r\n`'s `\r`? Zig keeps `\r` inside; the token ends at `\n`
                T::MultilineStringLiteralLine
            }
            b'/' => match at(i + 1) {
                b'/' => {
                    // comments: `//!` container doc, `///` doc (not `////`), else skipped
                    let doc = if at(i + 2) == b'!' {
                        Some(T::ContainerDocComment)
                    } else if at(i + 2) == b'/' && at(i + 3) != b'/' {
                        Some(T::DocComment)
                    } else {
                        None
                    };
                    while i < len && b[i] != b'\n' {
                        i += 1;
                    }
                    match doc {
                        Some(t) => {
                            let mut end = i;
                            if end > start && b[end - 1] == b'\r' {
                                end -= 1;
                            }
                            out.push(Tok { tag: t, start, end });
                        }
                        None => {}
                    }
                    continue 'tokens;
                }
                b'=' => {
                    i += 2;
                    T::SlashEqual
                }
                _ => one!(T::Slash),
            },
            b'0'..=b'9' => {
                i = number_end(b, i);
                T::NumberLiteral
            }
            _ => {
                out.push(Tok { tag: T::Invalid, start, end: start });
                return out;
            }
        };
        out.push(Tok { tag, start, end: i });
    }
}

/// End of a string or char literal starting at `i` (on the quote); usize::MAX: invalid.
fn string_end(b: &[u8], mut i: usize, quote: u8) -> usize {
    i += 1;
    while i < b.len() {
        match b[i] {
            b'\n' => return usize::MAX,
            b'\\' => {
                if matches!(b.get(i + 1), None | Some(b'\n')) {
                    return usize::MAX;
                }
                i += 2;
            }
            c if c == quote => return i + 1,
            _ => i += 1,
        }
    }
    usize::MAX
}

/// The `int`/`float` states of the tokenizer from the first digit at `i`.
fn number_end(b: &[u8], mut i: usize) -> usize {
    let at = |k: usize| b.get(k).copied().unwrap_or(0);
    let digit = |c: u8| matches!(c, b'_' | b'a'..=b'd' | b'f'..=b'o' | b'q'..=b'z' | b'A'..=b'D' | b'F'..=b'O' | b'Q'..=b'Z' | b'0'..=b'9');
    i += 1;
    let mut float = false;
    loop {
        let c = at(i);
        if c == b'.' && !float {
            // int_period: a digit (or exponent) after the dot makes a float, else the number ends
            let d = at(i + 1);
            if digit(d) {
                i += 2;
                float = true;
                continue;
            }
            if matches!(d, b'e' | b'E' | b'p' | b'P') {
                i += 1;
                float = true;
                continue;
            }
            return i;
        }
        if digit(c) {
            i += 1;
            continue;
        }
        if matches!(c, b'e' | b'E' | b'p' | b'P') {
            i += 1;
            if matches!(at(i), b'-' | b'+') {
                i += 1;
                float = true;
            }
            continue;
        }
        return i;
    }
}

// ---- parser ----------------------------------------------------------------------------------

#[derive(Debug)]
pub struct SyntaxError {
    pub offset: usize,
    pub message: String,
}

type R<T> = Result<T, SyntaxError>;

/// What a parsed expression is, as far as the model needs.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Identifier,
    FieldAccess,
    Container(usize),
    Import,
    StringLiteral,
    /// `error{…}`
    ErrorSet,
    Other,
}

#[derive(Debug, Clone, Copy)]
struct Node {
    first: usize,
    last: usize,
    kind: Kind,
}

pub fn parse(src: &[u8]) -> R<Model> {
    let tokens = tokenize(src);
    if let Some(t) = tokens.iter().find(|t| t.tag == T::Invalid) {
        return Err(SyntaxError { offset: t.start, message: "invalid token".into() });
    }
    let lines = line_starts(src);
    let mut p = P { src, t: tokens, i: 0, m: Model::default(), container: None, func: None, complexity: None, lines, last_ret: String::new() };
    p.root()?;
    Ok(p.m)
}

fn line_starts(src: &[u8]) -> Vec<usize> {
    let mut v = vec![0];
    v.extend(src.iter().enumerate().filter(|&(_, &c)| c == b'\n').map(|(i, _)| i + 1));
    v
}

struct P<'a> {
    src: &'a [u8],
    t: Vec<Tok>,
    i: usize,
    m: Model,
    container: Option<usize>,
    func: Option<usize>,
    complexity: Option<ComplexityBuilder>,
    lines: Vec<usize>,
    /// the return type text of the last prototype parsed (`!T`, `?*T`, `E!T`).
    last_ret: String,
}

impl P<'_> {
    fn tag(&self, k: usize) -> T {
        self.t.get(k).map(|t| t.tag).unwrap_or(T::Eof)
    }
    fn cur(&self) -> T {
        self.tag(self.i)
    }
    fn next(&mut self) -> usize {
        let r = self.i;
        self.i += 1;
        r
    }
    fn eat(&mut self, tag: T) -> Option<usize> {
        if self.cur() == tag {
            Some(self.next())
        } else {
            None
        }
    }
    fn eat_seq(&mut self, tags: &[T]) -> Option<usize> {
        if tags.iter().enumerate().all(|(k, t)| self.tag(self.i + k) == *t) {
            let r = self.i;
            self.i += tags.len();
            Some(r)
        } else {
            None
        }
    }
    fn fail<X>(&self, message: &str) -> R<X> {
        Err(SyntaxError { offset: self.t.get(self.i).map(|t| t.start).unwrap_or(0), message: message.into() })
    }
    fn expect(&mut self, tag: T) -> R<usize> {
        if self.cur() == tag {
            Ok(self.next())
        } else {
            self.fail(&format!("expected {tag:?}"))
        }
    }
    fn text(&self, k: usize) -> String {
        let t = self.t[k];
        String::from_utf8_lossy(&self.src[t.start..t.end]).into_owned()
    }
    fn span_text(&self, first: usize, last: usize) -> String {
        String::from_utf8_lossy(&self.src[self.t[first].start..self.t[last].end]).into_owned()
    }
    /// 1-based line and byte column of a token.
    fn pos(&self, k: usize) -> (usize, usize) {
        let off = self.t[k].start;
        let line = self.lines.partition_point(|&s| s <= off);
        (line, off - self.lines[line - 1] + 1)
    }
    fn line_of(&self, k: usize) -> usize {
        self.pos(k).0
    }
    fn node(&self, first: usize, kind: Kind) -> Node {
        Node { first, last: self.i.saturating_sub(1), kind }
    }
    fn cx(&mut self, f: impl FnOnce(&mut ComplexityBuilder)) {
        if let Some(c) = self.complexity.as_mut() {
            f(c);
        }
    }
    fn local(&mut self, name_tok: usize) {
        if let Some(f) = self.func {
            let name = self.text(name_tok);
            // every declaration of the name; a single `const/var x = init;` fills the initializer
            self.m.funcs[f].bindings.push((name.clone(), String::new()));
            if !self.m.funcs[f].locals.contains(&name) {
                self.m.funcs[f].locals.push(name);
            }
        }
    }

    /// `f`, `a.f` or `&a.f` as a whole expression.
    fn named_value(&mut self, first: usize, last: usize) {
        let first = if self.tag(first) == T::Ampersand { first + 1 } else { first };
        let path = first <= last && (first..=last).all(|k| self.tag(k) == if (k - first) % 2 == 0 { T::Identifier } else { T::Period }) && self.tag(last) == T::Identifier;
        let local = self.func.is_some_and(|f| last == first && self.m.funcs[f].locals.contains(&self.text(first)));
        if path && !local {
            let (line, col) = self.pos(last);
            let callee = self.span_text(first, last);
            self.m.calls.push(Call { container: self.container, func: self.func, callee, line, col, args: 0, value: true });
        }
    }

    /// the capture `name` of the payload that opens at token `pipe`: what it is taken from, as `|?e`
    /// (the value of an optional or of an error union: `if (e) |x|`, `while (e) |x|`) or `|[e` (an element: `for (e) |x|`);
    /// `index`: its position in the payload.
    fn capture(&mut self, name: usize, pipe: usize, index: usize) {
        self.local(name);
        let Some(f) = self.func.filter(|_| pipe > 2 && self.tag(pipe - 1) == T::RParen) else { return };
        let mut open = pipe - 1;
        let mut depth = 0i32;
        let mut commas = Vec::new();
        loop {
            match self.tag(open) {
                T::RParen | T::RBracket | T::RBrace => depth += 1,
                T::LParen | T::LBracket | T::LBrace => depth -= 1,
                T::Comma if depth == 1 => commas.push(open),
                _ => {}
            }
            if depth == 0 || open == 0 {
                break;
            }
            open -= 1;
        }
        commas.reverse();
        let keyword = open.checked_sub(1).map(|k| self.text(k)).unwrap_or_default();
        let first = if index == 0 { open + 1 } else { commas.get(index - 1).map_or(pipe, |c| c + 1) };
        let last = commas.get(index).copied().unwrap_or(pipe - 1);
        if first < last {
            let text = self.span_text(first, last - 1);
            let init = match keyword.as_str() {
                "for" => format!("|[{text}"),
                "if" | "while" if index == 0 => format!("|?{text}"),
                _ => return,
            };
            if let Some(b) = self.m.funcs[f].bindings.last_mut() {
                b.1 = init;
            }
        }
    }

    fn eat_doc_comments(&mut self) {
        while self.eat(T::DocComment).is_some() {}
    }

    // ---- containers --------------------------------------------------------------------------

    fn root(&mut self) -> R<()> {
        self.container_members()?;
        if self.cur() != T::Eof {
            return self.fail("expected top-level declaration");
        }
        Ok(())
    }

    fn container_members(&mut self) -> R<()> {
        while self.eat(T::ContainerDocComment).is_some() {}
        loop {
            self.eat_doc_comments();
            match self.cur() {
                T::KwTest => self.test_decl()?,
                T::KwComptime if self.tag(self.i + 1) == T::LBrace => {
                    self.next();
                    self.block()?;
                }
                T::KwComptime => {
                    self.container_field()?;
                    if !self.after_field()? {
                        break;
                    }
                }
                T::KwPub | T::KwConst | T::KwVar | T::KwThreadlocal | T::KwExport | T::KwExtern | T::KwInline | T::KwNoinline | T::KwFn
                    if !(self.cur() == T::KwExtern && matches!(self.tag(self.i + 1), T::KwStruct | T::KwUnion | T::KwEnum | T::KwOpaque))
                        && !(self.cur() == T::KwInline && matches!(self.tag(self.i + 1), T::KwFor | T::KwWhile)) =>
                {
                    let is_pub = self.eat(T::KwPub).is_some();
                    self.top_level_decl(is_pub)?;
                }
                T::Eof | T::RBrace => break,
                _ => {
                    self.container_field()?;
                    if !self.after_field()? {
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// After a field: `,` continues, `}`/eof ends the members; anything else is an error.
    fn after_field(&mut self) -> R<bool> {
        match self.cur() {
            T::Comma => {
                self.next();
                Ok(true)
            }
            T::RBrace | T::Eof => Ok(false),
            _ => self.fail("expected comma after field"),
        }
    }

    fn test_decl(&mut self) -> R<()> {
        let test_tok = self.next();
        let name = match self.cur() {
            T::StringLiteral | T::Identifier => {
                let k = self.next();
                self.text(k).trim_matches('"').to_owned()
            }
            _ => String::new(),
        };
        let (line, col) = self.pos(test_tok);
        let index = self.m.funcs.len();
        self.m.funcs.push(Func {
            kind: "test".into(),
            name,
            container: self.container,
            is_pub: false,
            line,
            col,
            start_line: line,
            end_line: line,
            params: Vec::new(),
            locals: Vec::new(),
            ret: String::new(),
            bindings: Vec::new(),
            complexity: ComplexityMetrics::default(),
            signature: String::new(),
        });
        let outer = self.func.replace(index);
        let outer_cx = self.complexity.replace(ComplexityBuilder::new());
        if self.cur() != T::LBrace {
            return self.fail("expected block");
        }
        self.block()?;
        self.m.funcs[index].end_line = self.line_of(self.i - 1);
        self.m.funcs[index].complexity = std::mem::replace(&mut self.complexity, outer_cx).map(ComplexityBuilder::build).unwrap_or_default();
        self.m.funcs[index].signature = self.span_text(test_tok, test_tok + if self.m.funcs[index].name.is_empty() { 0 } else { 1 });
        self.func = outer;
        Ok(())
    }

    /// Decl <- (export / inline / noinline)? FnProto (; / Block) / extern STRING? FnProto ; /
    /// (export / extern STRING?)? threadlocal? VarDecl
    fn top_level_decl(&mut self, is_pub: bool) -> R<()> {
        let decl_start = if is_pub { self.i - 1 } else { self.i };
        let mut is_extern = false;
        let mut expect_fn = false;
        match self.cur() {
            T::KwExtern => {
                self.next();
                self.eat(T::StringLiteral);
                is_extern = true;
            }
            T::KwExport => {
                self.next();
            }
            T::KwInline | T::KwNoinline => {
                self.next();
                expect_fn = true;
            }
            _ => {}
        }
        if self.cur() == T::KwFn {
            let fn_tok = self.i;
            let (name_tok, params) = self.fn_proto()?;
            match self.cur() {
                T::Semicolon => {
                    self.next();
                    if let Some(name) = name_tok {
                        self.record_fn(name, decl_start, fn_tok, params, is_pub, None)?;
                    }
                    return Ok(());
                }
                T::LBrace => {
                    if is_extern {
                        return self.fail("extern fn with a body");
                    }
                    let name = name_tok.unwrap_or(fn_tok);
                    self.record_fn(name, decl_start, fn_tok, params, is_pub, Some(()))?;
                    return Ok(());
                }
                _ => return self.fail("expected semicolon or block"),
            }
        }
        if expect_fn {
            return self.fail("expected fn");
        }
        let threadlocal = self.eat(T::KwThreadlocal).is_some();
        if matches!(self.cur(), T::KwConst | T::KwVar) {
            return self.global_var_decl();
        }
        let _ = threadlocal;
        self.fail("expected declaration")
    }

    /// A function declaration whose prototype was just parsed; with `body` the block follows.
    fn record_fn(&mut self, name_tok: usize, decl_start: usize, fn_tok: usize, params: Vec<Param>, is_pub: bool, body: Option<()>) -> R<()> {
        let (line, col) = self.pos(name_tok);
        let signature = self.span_text(decl_start, self.i - 1);
        let index = self.m.funcs.len();
        self.m.funcs.push(Func {
            kind: "fn".into(),
            name: self.text(name_tok),
            container: self.container,
            is_pub,
            line,
            col,
            start_line: self.line_of(decl_start),
            end_line: self.line_of(self.i - 1),
            params,
            locals: Vec::new(),
            ret: std::mem::take(&mut self.last_ret),
            bindings: Vec::new(),
            complexity: ComplexityMetrics::default(),
            signature,
        });
        let _ = fn_tok;
        if body.is_some() {
            let outer = self.func.replace(index);
            let outer_cx = self.complexity.replace(ComplexityBuilder::new());
            self.block()?;
            self.m.funcs[index].end_line = self.line_of(self.i - 1);
            self.m.funcs[index].complexity = std::mem::replace(&mut self.complexity, outer_cx).map(ComplexityBuilder::build).unwrap_or_default();
            self.func = outer;
        }
        Ok(())
    }

    /// FnProto: the name token and the parameters (name, type text).
    fn fn_proto(&mut self) -> R<(Option<usize>, Vec<Param>)> {
        self.expect(T::KwFn)?;
        let name = self.eat(T::Identifier);
        let params = self.param_decl_list()?;
        self.byte_align()?;
        self.paren_clause(T::KwAddrspace)?;
        self.paren_clause(T::KwLinksection)?;
        self.paren_clause(T::KwCallconv)?;
        let bang = self.eat(T::Bang);
        match self.type_expr()? {
            Some(ret) => self.last_ret = self.span_text(bang.unwrap_or(ret.first), ret.last),
            None => self.last_ret = String::new(), // Parse.zig warns (expected_return_type) and continues
        }
        Ok((name, params))
    }

    fn param_decl_list(&mut self) -> R<Vec<Param>> {
        self.expect(T::LParen)?;
        let mut params = Vec::new();
        loop {
            if self.eat(T::RParen).is_some() {
                break;
            }
            self.eat_doc_comments();
            match self.cur() {
                T::KwNoalias | T::KwComptime => {
                    self.next();
                }
                T::Ellipsis3 => {
                    self.next();
                    match self.cur() {
                        T::Comma => {
                            self.next();
                            continue;
                        }
                        T::RParen => {
                            self.next();
                            break;
                        }
                        _ => return self.fail("expected , or )"),
                    }
                }
                _ => {}
            }
            let name = self.eat_seq(&[T::Identifier, T::Colon]).map(|k| self.text(k));
            let ty = if let Some(k) = self.eat(T::KwAnytype) {
                self.text(k)
            } else {
                let start = self.i;
                match self.type_expr()? {
                    Some(n) => self.span_text(n.first, n.last),
                    None => {
                        self.i = start;
                        return self.fail("expected parameter type");
                    }
                }
            };
            params.push(Param { name: name.unwrap_or_default(), ty });
            match self.cur() {
                T::Comma => {
                    self.next();
                }
                T::RParen => {
                    self.next();
                    break;
                }
                T::Colon | T::RBrace | T::RBracket => return self.fail("expected )"),
                _ => {} // warn: expected comma after param
            }
        }
        Ok(params)
    }

    fn byte_align(&mut self) -> R<()> {
        self.paren_clause(T::KwAlign)
    }

    /// `kw ( Expr )` (align, addrspace, linksection, callconv).
    fn paren_clause(&mut self, kw: T) -> R<()> {
        if self.eat(kw).is_none() {
            return Ok(());
        }
        self.expect(T::LParen)?;
        self.expect_expr()?;
        self.expect(T::RParen)?;
        Ok(())
    }

    /// VarDeclProto: returns the name token.
    fn var_decl_proto(&mut self) -> R<Option<usize>> {
        if !matches!(self.cur(), T::KwConst | T::KwVar) {
            return Ok(None);
        }
        self.next();
        let name = self.expect(T::Identifier)?;
        if self.eat(T::Colon).is_some() {
            self.expect_type_expr()?;
        }
        self.byte_align()?;
        self.paren_clause(T::KwAddrspace)?;
        self.paren_clause(T::KwLinksection)?;
        Ok(Some(name))
    }

    /// GlobalVarDecl <- VarDeclProto (EQUAL Expr?) SEMICOLON
    fn global_var_decl(&mut self) -> R<()> {
        let name = self.var_decl_proto()?.expect("const or var");
        let init = match self.cur() {
            T::EqualEqual | T::Equal => {
                self.next();
                Some(self.expect_expr()?)
            }
            _ => None,
        };
        if let Some(init) = init {
            match init.kind {
                Kind::Container(c) => {
                    let (line, col) = self.pos(name);
                    self.m.containers[c].name = Some(self.text(name));
                    self.m.containers[c].line = line;
                    self.m.containers[c].col = col;
                }
                kind if self.func.is_none() => {
                    if kind == Kind::ErrorSet {
                        // `const E = error{…};` declares a type (searchable, never a call target)
                        let (line, col) = self.pos(name);
                        self.m.types.push(TypeDecl {
                            kind: "error_set".into(),
                            name: self.text(name),
                            container: self.container,
                            line,
                            col,
                            start_line: line,
                            end_line: self.line_of(init.last),
                        });
                    }
                    let value = self.span_text(init.first, init.last);
                    self.m.decls.push(Decl { container: self.container, name: self.text(name), value, is_fn_value: matches!(kind, Kind::Identifier | Kind::FieldAccess) });
                }
                _ => {}
            }
        }
        self.expect(T::Semicolon)?;
        Ok(())
    }

    /// ContainerField <- comptime? (IDENTIFIER COLON)? TypeExpr ByteAlign? (EQUAL Expr)?
    fn container_field(&mut self) -> R<()> {
        self.eat(T::KwComptime);
        let name = self.eat_seq(&[T::Identifier, T::Colon]).map(|k| self.text(k));
        let ty = self.expect_type_expr()?;
        if let Some(name) = name {
            let ty = self.span_text(ty.first, ty.last);
            self.m.fields.push(crate::model::Field { container: self.container, name, ty });
        }
        self.byte_align()?;
        if self.eat(T::Equal).is_some() {
            self.expect_expr()?;
        }
        Ok(())
    }

    // ---- statements ----------------------------------------------------------------------------

    fn block(&mut self) -> R<Node> {
        let first = self.expect(T::LBrace)?;
        loop {
            if self.cur() == T::RBrace {
                break;
            }
            if self.cur() == T::Eof {
                return self.fail("expected }");
            }
            self.statement(true)?;
        }
        self.expect(T::RBrace)?;
        Ok(self.node(first, Kind::Other))
    }

    fn statement(&mut self, block_level: bool) -> R<()> {
        if self.eat(T::KwComptime).is_some() {
            if self.block_expr()?.is_some() {
                return Ok(());
            }
            if block_level {
                return self.var_decl_expr_statement();
            }
            self.expect_assign_expr()?;
            return self.expect(T::Semicolon).map(|_| ());
        }
        match self.cur() {
            T::KwNosuspend | T::KwSuspend => {
                self.next();
                return self.expect_block_expr_statement();
            }
            T::KwDefer if block_level => {
                self.next();
                return self.expect_block_expr_statement();
            }
            T::KwErrdefer if block_level => {
                self.next();
                self.payload()?;
                return self.expect_block_expr_statement();
            }
            T::KwIf => return self.if_statement(),
            T::KwEnum | T::KwStruct | T::KwUnion if self.tag(self.i + 1) == T::Identifier => {
                return self.fail("C-style container declaration");
            }
            _ => {}
        }
        if self.labeled_statement()? {
            return Ok(());
        }
        if block_level {
            self.var_decl_expr_statement()
        } else {
            self.expect_assign_expr()?;
            self.expect(T::Semicolon).map(|_| ())
        }
    }

    /// VarDeclExprStatement / VarAssignStatement
    fn var_decl_expr_statement(&mut self) -> R<()> {
        let mut decls: Vec<usize> = Vec::new();
        let mut count = 0;
        loop {
            if let Some(name) = self.var_decl_proto()? {
                decls.push(name);
            } else if self.expr()?.is_none() {
                return self.fail(if count == 0 { "expected statement" } else { "expected expression or declaration" });
            }
            count += 1;
            if self.eat(T::Comma).is_none() {
                break;
            }
        }
        for d in &decls {
            self.local(*d);
        }
        let single = self.func.filter(|_| count == 1 && decls.len() == 1).map(|f| (f, self.m.funcs[f].bindings.len() - 1));
        // the written type of `const x: T = …` is kept in place of the initializer, as `: T`
        let written = decls.first().filter(|_| single.is_some()).filter(|n| self.tag(**n + 1) == T::Colon && self.i > **n + 2)
            .map(|n| format!(": {}", self.span_text(*n + 2, self.i - 1)));
        if self.eat(T::Equal).is_some() {
            let rhs = self.expect_expr()?;
            self.named_value(rhs.first, rhs.last);
            if let Some((f, index)) = single {
                self.m.funcs[f].bindings[index].1 = written.unwrap_or_else(|| self.span_text(rhs.first, rhs.last));
            }
            if let (1, [name], Kind::Container(c)) = (count, decls.as_slice(), rhs.kind) {
                let (line, col) = self.pos(*name);
                self.m.containers[c].name = Some(self.text(*name));
                self.m.containers[c].line = line;
                self.m.containers[c].col = col;
            }
            return self.expect(T::Semicolon).map(|_| ());
        }
        {
            if count > 1 {
                if self.eat(T::EqualEqual).is_some() {
                    self.expect_expr()?;
                    return self.expect(T::Semicolon).map(|_| ());
                }
                return self.fail("expected =");
            }
            if !decls.is_empty() {
                if self.eat(T::EqualEqual).is_some() {
                    self.expect_expr()?;
                    return self.expect(T::Semicolon).map(|_| ());
                }
                return self.fail("expected =");
            }
            // finishAssignExpr on the single expression
            if assign_op(self.cur()) {
                self.next();
                self.expect_expr()?;
            }
            self.expect(T::Semicolon).map(|_| ())
        }
    }

    fn if_statement(&mut self) -> R<()> {
        self.expect(T::KwIf)?;
        self.cx(|c| {
            c.add_branch();
            c.enter_scope();
        });
        self.expect(T::LParen)?;
        self.expect_expr()?;
        self.expect(T::RParen)?;
        self.ptr_payload()?;
        let mut else_required = false;
        if self.block_expr()?.is_none() {
            if self.assign_expr()?.is_none() {
                return self.fail("expected block or assignment");
            }
            if self.eat(T::Semicolon).is_some() {
                self.cx(|c| c.exit_scope());
                return Ok(());
            }
            else_required = true;
        }
        if self.eat(T::KwElse).is_none() {
            let _ = else_required; // warn: expected_semi_or_else
            self.cx(|c| c.exit_scope());
            return Ok(());
        }
        self.payload()?;
        self.statement(false)?;
        self.cx(|c| c.exit_scope());
        Ok(())
    }

    /// LabeledStatement <- BlockLabel? (Block / LoopStatement / SwitchExpr)
    fn labeled_statement(&mut self) -> R<bool> {
        let label = self.eat_seq(&[T::Identifier, T::Colon]);
        if self.cur() == T::LBrace {
            self.block()?;
            return Ok(true);
        }
        if self.loop_statement()? {
            return Ok(true);
        }
        if self.cur() == T::KwSwitch {
            self.switch_expr()?;
            return Ok(true);
        }
        if label.is_some() {
            return self.fail("expected labelable");
        }
        Ok(false)
    }

    fn loop_statement(&mut self) -> R<bool> {
        let inline = self.eat(T::KwInline);
        match self.cur() {
            T::KwFor => {
                self.for_statement()?;
                Ok(true)
            }
            T::KwWhile => {
                self.while_statement()?;
                Ok(true)
            }
            _ if inline.is_some() => self.fail("expected inlinable"),
            _ => Ok(false),
        }
    }

    fn loop_enter(&mut self) {
        self.cx(|c| {
            c.add_loop();
            c.enter_scope();
        });
    }

    fn for_statement(&mut self) -> R<()> {
        self.expect(T::KwFor)?;
        self.loop_enter();
        self.for_prefix()?;
        let mut seen_semicolon = false;
        if self.block_expr()?.is_none() {
            if self.assign_expr()?.is_none() {
                return self.fail("expected block or assignment");
            }
            if self.eat(T::Semicolon).is_some() {
                seen_semicolon = true;
            }
        }
        if !seen_semicolon && self.eat(T::KwElse).is_some() {
            self.statement(false)?;
        }
        self.cx(|c| c.exit_scope());
        Ok(())
    }

    fn while_statement(&mut self) -> R<()> {
        self.expect(T::KwWhile)?;
        self.loop_enter();
        self.expect(T::LParen)?;
        self.expect_expr()?;
        self.expect(T::RParen)?;
        self.ptr_payload()?;
        self.while_continue_expr()?;
        if self.block_expr()?.is_none() {
            if self.assign_expr()?.is_none() {
                return self.fail("expected block or assignment");
            }
            if self.eat(T::Semicolon).is_some() {
                self.cx(|c| c.exit_scope());
                return Ok(());
            }
        }
        if self.eat(T::KwElse).is_some() {
            self.payload()?;
            self.statement(false)?;
        }
        self.cx(|c| c.exit_scope());
        Ok(())
    }

    fn block_expr_statement(&mut self) -> R<bool> {
        if self.block_expr()?.is_some() {
            return Ok(true);
        }
        if self.assign_expr()?.is_some() {
            self.expect(T::Semicolon)?;
            return Ok(true);
        }
        Ok(false)
    }

    fn expect_block_expr_statement(&mut self) -> R<()> {
        if self.block_expr_statement()? {
            Ok(())
        } else {
            self.fail("expected block or expression")
        }
    }

    /// BlockExpr <- BlockLabel? Block
    fn block_expr(&mut self) -> R<Option<Node>> {
        match self.cur() {
            T::Identifier if self.tag(self.i + 1) == T::Colon && self.tag(self.i + 2) == T::LBrace => {
                self.i += 2;
                self.block().map(Some)
            }
            T::LBrace => self.block().map(Some),
            _ => Ok(None),
        }
    }

    fn assign_expr(&mut self) -> R<Option<Node>> {
        let Some(e) = self.expr()? else { return Ok(None) };
        if self.cur() == T::Comma {
            while self.eat(T::Comma).is_some() {
                self.expect_expr()?;
            }
            self.expect(T::Equal)?;
            self.expect_expr()?;
        } else if assign_op(self.cur()) {
            self.next();
            self.expect_expr()?;
        }
        Ok(Some(e))
    }

    fn expect_assign_expr(&mut self) -> R<()> {
        if self.assign_expr()?.is_none() {
            return self.fail("expected expression or assignment");
        }
        Ok(())
    }

    fn single_assign_expr(&mut self) -> R<()> {
        if self.expr()?.is_none() {
            return self.fail("expected expression or assignment");
        }
        if assign_op(self.cur()) {
            self.next();
            self.expect_expr()?;
        }
        Ok(())
    }

    // ---- expressions --------------------------------------------------------------------------

    fn expr(&mut self) -> R<Option<Node>> {
        self.expr_precedence(0)
    }

    fn expect_expr(&mut self) -> R<Node> {
        match self.expr()? {
            Some(n) => Ok(n),
            None => self.fail("expected expression"),
        }
    }

    fn expr_precedence(&mut self, min_prec: i32) -> R<Option<Node>> {
        let Some(mut node) = self.prefix_expr()? else { return Ok(None) };
        let mut banned = -1;
        loop {
            let (prec, none_assoc) = oper(self.cur());
            if prec < min_prec {
                break;
            }
            if prec == banned {
                return self.fail("chained comparison operators");
            }
            let op = self.next();
            if self.t[op].tag == T::KwCatch {
                self.payload()?;
                self.cx(|c| c.add_exception_handler());
            }
            if matches!(self.t[op].tag, T::KwAnd | T::KwOr) {
                self.cx(|c| c.add_logical_operator());
            }
            let Some(rhs) = self.expr_precedence(prec + 1)? else {
                // warn: expected_expr
                return Ok(Some(node));
            };
            node = Node { first: node.first, last: rhs.last, kind: Kind::Other };
            if none_assoc {
                banned = prec;
            }
        }
        Ok(Some(node))
    }

    fn prefix_expr(&mut self) -> R<Option<Node>> {
        match self.cur() {
            T::Bang | T::Minus | T::Tilde | T::MinusPercent | T::Ampersand | T::KwTry => {
                let first = self.next();
                let Some(_) = self.prefix_expr()? else { return self.fail("expected prefix expression") };
                Ok(Some(self.node(first, Kind::Other)))
            }
            _ => self.primary_expr(),
        }
    }

    fn primary_expr(&mut self) -> R<Option<Node>> {
        let first = self.i;
        match self.cur() {
            T::KwAsm => {
                self.asm_expr()?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::KwIf => {
                self.if_expr(false)?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::KwBreak | T::KwContinue => {
                self.next();
                self.eat_seq(&[T::Colon, T::Identifier]);
                self.expr()?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::KwComptime | T::KwNosuspend | T::KwResume => {
                self.next();
                self.expect_expr()?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::KwReturn => {
                self.next();
                self.cx(|c| c.add_early_return());
                self.expr()?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::Identifier if self.tag(self.i + 1) == T::Colon => match self.tag(self.i + 2) {
                T::KwInline => {
                    self.i += 3;
                    match self.cur() {
                        T::KwFor => self.for_expr(false)?,
                        T::KwWhile => self.while_expr(false)?,
                        _ => return self.fail("expected inlinable"),
                    }
                    Ok(Some(self.node(first, Kind::Other)))
                }
                T::KwFor => {
                    self.i += 2;
                    self.for_expr(false)?;
                    Ok(Some(self.node(first, Kind::Other)))
                }
                T::KwWhile => {
                    self.i += 2;
                    self.while_expr(false)?;
                    Ok(Some(self.node(first, Kind::Other)))
                }
                _ => self.curly_suffix_expr(),
            },
            T::KwInline => {
                self.next();
                match self.cur() {
                    T::KwFor => self.for_expr(false)?,
                    T::KwWhile => self.while_expr(false)?,
                    _ => return self.fail("expected inlinable"),
                }
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::KwFor => {
                self.for_expr(false)?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::KwWhile => {
                self.while_expr(false)?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::LBrace => self.block().map(Some),
            _ => self.curly_suffix_expr(),
        }
    }

    /// IfPrefix (Expr / TypeExpr) (else Payload? …)?
    fn if_expr(&mut self, type_body: bool) -> R<()> {
        self.expect(T::KwIf)?;
        self.cx(|c| {
            c.add_branch();
            c.enter_scope();
        });
        self.expect(T::LParen)?;
        self.expect_expr()?;
        self.expect(T::RParen)?;
        self.ptr_payload()?;
        self.body(type_body)?;
        if self.eat(T::KwElse).is_some() {
            self.payload()?;
            self.body(type_body)?;
        }
        self.cx(|c| c.exit_scope());
        Ok(())
    }

    fn body(&mut self, type_body: bool) -> R<Node> {
        if type_body {
            self.expect_type_expr()
        } else {
            self.expect_expr()
        }
    }

    fn for_expr(&mut self, type_body: bool) -> R<()> {
        self.expect(T::KwFor)?;
        self.loop_enter();
        self.for_prefix()?;
        self.body(type_body)?;
        if self.eat(T::KwElse).is_some() {
            self.body(type_body)?;
        }
        self.cx(|c| c.exit_scope());
        Ok(())
    }

    fn while_expr(&mut self, type_body: bool) -> R<()> {
        self.expect(T::KwWhile)?;
        self.loop_enter();
        self.expect(T::LParen)?;
        self.expect_expr()?;
        self.expect(T::RParen)?;
        self.ptr_payload()?;
        self.while_continue_expr()?;
        self.body(type_body)?;
        if self.eat(T::KwElse).is_some() {
            self.payload()?;
            self.body(type_body)?;
        }
        self.cx(|c| c.exit_scope());
        Ok(())
    }

    /// ForPrefix <- for ( ForInput (, ForInput)* ,? ) ForPayload
    fn for_prefix(&mut self) -> R<()> {
        self.expect(T::LParen)?;
        loop {
            self.expect_expr()?;
            if self.eat(T::Ellipsis2).is_some() {
                self.expr()?;
            }
            match self.cur() {
                T::Comma => {
                    self.next();
                }
                T::RParen => {
                    self.next();
                    break;
                }
                T::Colon | T::RBrace | T::RBracket => return self.fail("expected )"),
                _ => {} // warn
            }
            if self.eat(T::RParen).is_some() {
                break;
            }
        }
        if self.eat(T::Pipe).is_none() {
            return Ok(()); // warn: expected_loop_payload
        }
        let pipe = self.i - 1;
        let mut index = 0;
        loop {
            self.eat(T::Asterisk);
            let name = self.expect(T::Identifier)?;
            self.capture(name, pipe, index);
            index += 1;
            match self.cur() {
                T::Comma => {
                    self.next();
                }
                T::Pipe => {
                    self.next();
                    break;
                }
                _ => {} // warn
            }
            if self.eat(T::Pipe).is_some() {
                break;
            }
        }
        Ok(())
    }

    fn while_continue_expr(&mut self) -> R<()> {
        if self.eat(T::Colon).is_none() {
            return Ok(());
        }
        self.expect(T::LParen)?;
        if self.assign_expr()?.is_none() {
            return self.fail("expected expression or assignment");
        }
        self.expect(T::RParen)?;
        Ok(())
    }

    fn payload(&mut self) -> R<()> {
        if self.eat(T::Pipe).is_none() {
            return Ok(());
        }
        let name = self.expect(T::Identifier)?;
        self.local(name);
        self.expect(T::Pipe)?;
        Ok(())
    }

    fn ptr_payload(&mut self) -> R<()> {
        if self.eat(T::Pipe).is_none() {
            return Ok(());
        }
        let pipe = self.i - 1;
        self.eat(T::Asterisk);
        let name = self.expect(T::Identifier)?;
        self.capture(name, pipe, 0);
        self.expect(T::Pipe)?;
        Ok(())
    }

    fn ptr_index_payload(&mut self) -> R<()> {
        if self.eat(T::Pipe).is_none() {
            return Ok(());
        }
        self.eat(T::Asterisk);
        let name = self.expect(T::Identifier)?;
        self.local(name);
        if self.eat(T::Comma).is_some() {
            let index = self.expect(T::Identifier)?;
            self.local(index);
        }
        self.expect(T::Pipe)?;
        Ok(())
    }

    /// CurlySuffixExpr <- TypeExpr InitList?
    fn curly_suffix_expr(&mut self) -> R<Option<Node>> {
        let Some(lhs) = self.type_expr()? else { return Ok(None) };
        if self.eat(T::LBrace).is_none() {
            return Ok(Some(lhs));
        }
        self.init_list_body()?;
        Ok(Some(self.node(lhs.first, Kind::Other)))
    }

    /// The items of an init list after `{`, up to and including `}`.
    fn init_list_body(&mut self) -> R<()> {
        if self.field_init()? {
            loop {
                match self.cur() {
                    T::Comma => {
                        self.next();
                    }
                    T::RBrace => {
                        self.next();
                        return Ok(());
                    }
                    T::Colon | T::RParen | T::RBracket => return self.fail("expected }"),
                    _ => {} // warn
                }
                if self.eat(T::RBrace).is_some() {
                    return Ok(());
                }
                if !self.field_init()? {
                    return self.fail("expected initializer");
                }
            }
        }
        loop {
            if self.eat(T::RBrace).is_some() {
                return Ok(());
            }
            self.expect_expr()?;
            match self.cur() {
                T::Comma => {
                    self.next();
                }
                T::RBrace => {
                    self.next();
                    return Ok(());
                }
                T::Colon | T::RParen | T::RBracket => return self.fail("expected }"),
                _ => {} // warn
            }
        }
    }

    /// FieldInit <- DOT IDENTIFIER EQUAL Expr
    fn field_init(&mut self) -> R<bool> {
        if self.eat_seq(&[T::Period, T::Identifier, T::Equal]).is_some() {
            self.expect_expr()?;
            return Ok(true);
        }
        Ok(false)
    }

    fn expect_type_expr(&mut self) -> R<Node> {
        match self.type_expr()? {
            Some(n) => Ok(n),
            None => self.fail("expected type expression"),
        }
    }

    /// TypeExpr <- PrefixTypeOp* ErrorUnionExpr
    fn type_expr(&mut self) -> R<Option<Node>> {
        let first = self.i;
        match self.cur() {
            T::QuestionMark => {
                self.next();
                self.expect_type_expr()?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::KwAnyframe if self.tag(self.i + 1) == T::Arrow => {
                self.i += 2;
                self.expect_type_expr()?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::Asterisk | T::AsteriskAsterisk => {
                self.next();
                self.ptr_modifiers()?;
                self.expect_type_expr()?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::LBracket => {
                if self.tag(self.i + 1) == T::Asterisk {
                    self.i += 2;
                    if self.cur() == T::Identifier {
                        // `[*c]`: the identifier `c` (else not consumed)
                        let k = self.i;
                        let ident = &self.src[self.t[k].start..self.t[k + 1].start];
                        if String::from_utf8_lossy(ident).trim_end() == "c" {
                            self.next();
                        }
                    } else if self.eat(T::Colon).is_some() {
                        self.expect_expr()?;
                    }
                    self.expect(T::RBracket)?;
                    self.ptr_modifiers()?;
                    self.expect_type_expr()?;
                    return Ok(Some(self.node(first, Kind::Other)));
                }
                self.next();
                let len = self.expr()?;
                if self.eat(T::Colon).is_some() {
                    self.expect_expr()?;
                }
                self.expect(T::RBracket)?;
                if len.is_none() {
                    self.ptr_modifiers()?;
                } else if matches!(self.cur(), T::KwAlign | T::KwConst | T::KwVolatile | T::KwAllowzero | T::KwAddrspace) {
                    return self.fail("pointer modifier on array child type");
                }
                self.expect_type_expr()?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            _ => self.error_union_expr(),
        }
    }

    fn ptr_modifiers(&mut self) -> R<()> {
        loop {
            match self.cur() {
                T::KwAlign => {
                    self.next();
                    self.expect(T::LParen)?;
                    self.expect_expr()?;
                    if self.eat(T::Colon).is_some() {
                        self.expect_expr()?;
                        self.expect(T::Colon)?;
                        self.expect_expr()?;
                    }
                    self.expect(T::RParen)?;
                }
                T::KwConst | T::KwVolatile | T::KwAllowzero => {
                    self.next();
                }
                T::KwAddrspace => self.paren_clause(T::KwAddrspace)?,
                _ => return Ok(()),
            }
        }
    }

    /// ErrorUnionExpr <- SuffixExpr (EXCLAMATIONMARK TypeExpr)?
    fn error_union_expr(&mut self) -> R<Option<Node>> {
        let Some(suffix) = self.suffix_expr()? else { return Ok(None) };
        if self.eat(T::Bang).is_none() {
            return Ok(Some(suffix));
        }
        self.expect_type_expr()?;
        Ok(Some(self.node(suffix.first, Kind::Other)))
    }

    /// SuffixExpr <- PrimaryTypeExpr (SuffixOp / FnCallArguments)*
    fn suffix_expr(&mut self) -> R<Option<Node>> {
        let Some(mut res) = self.primary_type_expr()? else { return Ok(None) };
        loop {
            if let Some(n) = self.suffix_op(res)? {
                res = n;
                continue;
            }
            if self.eat(T::LParen).is_none() {
                return Ok(Some(res));
            }
            let mut args = 0;
            loop {
                if self.eat(T::RParen).is_some() {
                    break;
                }
                let argument = self.expect_expr()?;
                self.named_value(argument.first, argument.last);
                args += 1;
                match self.cur() {
                    T::Comma => {
                        self.next();
                    }
                    T::RParen => {
                        self.next();
                        break;
                    }
                    T::Colon | T::RBrace | T::RBracket => return self.fail("expected )"),
                    _ => {} // warn
                }
            }
            let (line, col) = self.pos(res.last);
            let callee = self.span_text(res.first, res.last);
            self.m.calls.push(Call { container: self.container, func: self.func, callee, line, col, args, value: false });
            res = self.node(res.first, Kind::Other);
        }
    }

    fn suffix_op(&mut self, lhs: Node) -> R<Option<Node>> {
        match self.cur() {
            T::LBracket => {
                self.next();
                self.expect_expr()?;
                if self.eat(T::Ellipsis2).is_some() {
                    self.expr()?;
                    if self.eat(T::Colon).is_some() {
                        self.expect_expr()?;
                    }
                }
                self.expect(T::RBracket)?;
                Ok(Some(self.node(lhs.first, Kind::Other)))
            }
            T::PeriodAsterisk | T::InvalidPeriodAsterisks => {
                self.next();
                Ok(Some(self.node(lhs.first, Kind::Other)))
            }
            T::Period => match self.tag(self.i + 1) {
                T::Identifier => {
                    self.i += 2;
                    Ok(Some(self.node(lhs.first, Kind::FieldAccess)))
                }
                T::QuestionMark => {
                    self.i += 2;
                    Ok(Some(self.node(lhs.first, Kind::Other)))
                }
                T::LBrace => Ok(None),
                _ => {
                    self.next();
                    Ok(None) // warn: expected_suffix_op
                }
            },
            _ => Ok(None),
        }
    }

    fn primary_type_expr(&mut self) -> R<Option<Node>> {
        let first = self.i;
        match self.cur() {
            T::CharLiteral | T::NumberLiteral | T::KwUnreachable | T::KwAnyframe => {
                self.next();
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::StringLiteral => {
                self.next();
                Ok(Some(self.node(first, Kind::StringLiteral)))
            }
            T::Builtin => self.builtin_call().map(Some),
            T::KwFn => {
                self.fn_proto()?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::KwIf => {
                self.if_expr(true)?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::KwSwitch => {
                self.switch_expr()?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::KwExtern | T::KwPacked => {
                self.next();
                self.container_decl_auto(first).map(Some)
            }
            T::KwStruct | T::KwOpaque | T::KwEnum | T::KwUnion => self.container_decl_auto(first).map(Some),
            T::KwComptime => {
                self.next();
                self.expect_type_expr()?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::MultilineStringLiteralLine => {
                self.next();
                while self.cur() == T::MultilineStringLiteralLine {
                    self.next();
                }
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::Identifier => match (self.tag(self.i + 1), self.tag(self.i + 2)) {
                (T::Colon, T::KwInline) => {
                    self.i += 3;
                    match self.cur() {
                        T::KwFor => self.for_expr(true)?,
                        T::KwWhile => self.while_expr(true)?,
                        _ => return self.fail("expected inlinable"),
                    }
                    Ok(Some(self.node(first, Kind::Other)))
                }
                (T::Colon, T::KwFor) => {
                    self.i += 2;
                    self.for_expr(true)?;
                    Ok(Some(self.node(first, Kind::Other)))
                }
                (T::Colon, T::KwWhile) => {
                    self.i += 2;
                    self.while_expr(true)?;
                    Ok(Some(self.node(first, Kind::Other)))
                }
                (T::Colon, T::KwSwitch) => {
                    self.i += 2;
                    self.switch_expr()?;
                    Ok(Some(self.node(first, Kind::Other)))
                }
                (T::Colon, T::LBrace) => {
                    self.i += 2;
                    self.block()?;
                    Ok(Some(self.node(first, Kind::Other)))
                }
                _ => {
                    self.next();
                    Ok(Some(self.node(first, Kind::Identifier)))
                }
            },
            T::KwInline => {
                self.next();
                match self.cur() {
                    T::KwFor => self.for_expr(true)?,
                    T::KwWhile => self.while_expr(true)?,
                    _ => return self.fail("expected inlinable"),
                }
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::KwFor => {
                self.for_expr(true)?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::KwWhile => {
                self.while_expr(true)?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            T::Period => match self.tag(self.i + 1) {
                T::Identifier => {
                    self.i += 2;
                    Ok(Some(self.node(first, Kind::Other)))
                }
                T::LBrace => {
                    self.i += 2;
                    self.init_list_body()?;
                    Ok(Some(self.node(first, Kind::Other)))
                }
                _ => Ok(None),
            },
            T::KwError => match self.tag(self.i + 1) {
                T::LBrace => {
                    self.i += 2;
                    loop {
                        if self.eat(T::RBrace).is_some() {
                            break;
                        }
                        self.eat_doc_comments();
                        self.expect(T::Identifier)?;
                        match self.cur() {
                            T::Comma => {
                                self.next();
                            }
                            T::RBrace => {
                                self.next();
                                break;
                            }
                            T::Colon | T::RParen | T::RBracket => return self.fail("expected }"),
                            _ => {} // warn
                        }
                    }
                    // an error set literal (a type)
                    Ok(Some(self.node(first, Kind::ErrorSet)))
                }
                _ => {
                    self.next();
                    self.expect(T::Period)?;
                    self.expect(T::Identifier)?;
                    Ok(Some(self.node(first, Kind::Other)))
                }
            },
            T::LParen => {
                self.next();
                self.expect_expr()?;
                self.expect(T::RParen)?;
                Ok(Some(self.node(first, Kind::Other)))
            }
            _ => Ok(None),
        }
    }

    fn builtin_call(&mut self) -> R<Node> {
        let first = self.next();
        if self.eat(T::LParen).is_none() {
            // warn: expected_param_list; treated as an identifier
            return Ok(self.node(first, Kind::Other));
        }
        let mut params: Vec<Node> = Vec::new();
        loop {
            if self.eat(T::RParen).is_some() {
                break;
            }
            params.push(self.expect_expr()?);
            match self.cur() {
                T::Comma => {
                    self.next();
                }
                T::RParen => {
                    self.next();
                    break;
                }
                _ => {} // warn
            }
        }
        let name = self.text(first);
        if name == "@import" && params.len() == 1 && params[0].kind == Kind::StringLiteral {
            let (line, col) = self.pos(first);
            let s = self.text(params[0].first);
            self.m.imports.push(Import { name: s[1..s.len() - 1].to_owned(), line, col });
            return Ok(self.node(first, Kind::Import));
        }
        Ok(self.node(first, Kind::Other))
    }

    /// ContainerDeclAuto <- ContainerDeclType LBRACE ContainerMembers RBRACE
    fn container_decl_auto(&mut self, first: usize) -> R<Node> {
        let main = self.next();
        let kind = match self.t[main].tag {
            T::KwOpaque => "opaque",
            T::KwStruct => "struct",
            T::KwEnum => "enum",
            T::KwUnion => "union",
            _ => {
                self.i -= 1;
                return self.fail("expected container");
            }
        };
        match self.t[main].tag {
            T::KwStruct | T::KwEnum => {
                if self.eat(T::LParen).is_some() {
                    self.expect_expr()?;
                    self.expect(T::RParen)?;
                }
            }
            T::KwUnion => {
                if self.eat(T::LParen).is_some() {
                    if self.eat(T::KwEnum).is_some() {
                        if self.eat(T::LParen).is_some() {
                            self.expect_expr()?;
                            self.expect(T::RParen)?;
                        }
                        self.expect(T::RParen)?;
                    } else {
                        self.expect_expr()?;
                        self.expect(T::RParen)?;
                    }
                }
            }
            _ => {}
        }
        self.expect(T::LBrace)?;
        let (line, col) = self.pos(main);
        let index = self.m.containers.len();
        self.m.containers.push(Container { kind: kind.into(), name: None, parent: self.container, line, col, start_line: self.line_of(first), end_line: line });
        let outer = self.container.replace(index);
        // a container in a function body opens a new scope of declarations
        let outer_func = self.func.take();
        let outer_cx = self.complexity.take();
        self.container_members()?;
        self.expect(T::RBrace)?;
        self.container = outer;
        self.func = outer_func;
        self.complexity = outer_cx;
        self.m.containers[index].end_line = self.line_of(self.i - 1);
        Ok(self.node(first, Kind::Container(index)))
    }

    fn switch_expr(&mut self) -> R<()> {
        self.expect(T::KwSwitch)?;
        self.cx(|c| {
            c.add_branch();
            c.enter_scope();
        });
        self.expect(T::LParen)?;
        self.expect_expr()?;
        self.expect(T::RParen)?;
        self.expect(T::LBrace)?;
        loop {
            if !self.switch_prong()? {
                break;
            }
            match self.cur() {
                T::Comma => {
                    self.next();
                }
                T::Colon | T::RParen | T::RBrace | T::RBracket => break,
                _ => {} // warn
            }
        }
        self.expect(T::RBrace)?;
        self.cx(|c| c.exit_scope());
        Ok(())
    }

    /// SwitchProng <- inline? SwitchCase => PtrIndexPayload? SingleAssignExpr
    fn switch_prong(&mut self) -> R<bool> {
        let is_inline = self.eat(T::KwInline).is_some();
        if self.eat(T::KwElse).is_none() {
            let mut items = 0;
            loop {
                let Some(_) = self.expr()? else { break };
                if self.eat(T::Ellipsis3).is_some() {
                    self.expect_expr()?;
                }
                items += 1;
                if self.eat(T::Comma).is_none() {
                    break;
                }
            }
            if items == 0 {
                if is_inline {
                    self.i -= 1;
                }
                return Ok(false);
            }
        }
        self.cx(|c| c.add_branch());
        self.expect(T::EqualAngleBracketRight)?;
        self.ptr_index_payload()?;
        self.single_assign_expr()?;
        Ok(true)
    }

    /// AsmExpr <- asm volatile? ( Expr AsmOutput? )
    fn asm_expr(&mut self) -> R<()> {
        self.expect(T::KwAsm)?;
        self.eat(T::KwVolatile);
        self.expect(T::LParen)?;
        self.expect_expr()?;
        if self.eat(T::RParen).is_some() {
            return Ok(());
        }
        self.expect(T::Colon)?;
        while self.eat(T::LBracket).is_some() {
            // AsmOutputItem
            self.expect(T::Identifier)?;
            self.expect(T::RBracket)?;
            self.expect(T::StringLiteral)?;
            self.expect(T::LParen)?;
            if self.eat(T::Arrow).is_some() {
                self.expect_type_expr()?;
            } else {
                self.expect(T::Identifier)?;
            }
            self.expect(T::RParen)?;
            match self.cur() {
                T::Comma => {
                    self.next();
                }
                T::Colon | T::RParen | T::RBrace | T::RBracket => break,
                _ => {} // warn
            }
        }
        if self.eat(T::Colon).is_some() {
            while self.eat(T::LBracket).is_some() {
                // AsmInputItem
                self.expect(T::Identifier)?;
                self.expect(T::RBracket)?;
                self.expect(T::StringLiteral)?;
                self.expect(T::LParen)?;
                self.expect_expr()?;
                self.expect(T::RParen)?;
                match self.cur() {
                    T::Comma => {
                        self.next();
                    }
                    T::Colon | T::RParen | T::RBrace | T::RBracket => break,
                    _ => {} // warn
                }
            }
            if self.eat(T::Colon).is_some() {
                self.expect_expr()?;
            }
        }
        self.expect(T::RParen)?;
        Ok(())
    }
}

/// Binary operator precedence (Parse.zig `operTable`) and whether it is non-associative.
fn oper(t: T) -> (i32, bool) {
    match t {
        T::KwOr => (10, false),
        T::KwAnd => (20, false),
        T::EqualEqual | T::BangEqual | T::AngleBracketLeft | T::AngleBracketRight | T::AngleBracketLeftEqual | T::AngleBracketRightEqual => (30, true),
        T::Ampersand | T::Caret | T::Pipe | T::KwOrelse | T::KwCatch => (40, false),
        T::AngleBracketAngleBracketLeft | T::AngleBracketAngleBracketLeftPipe | T::AngleBracketAngleBracketRight => (50, false),
        T::Plus | T::Minus | T::PlusPlus | T::PlusPercent | T::MinusPercent | T::PlusPipe | T::MinusPipe => (60, false),
        T::PipePipe | T::Asterisk | T::Slash | T::Percent | T::AsteriskAsterisk | T::AsteriskPercent | T::AsteriskPipe => (70, false),
        _ => (-1, false),
    }
}

fn assign_op(t: T) -> bool {
    matches!(
        t,
        T::AsteriskEqual
            | T::SlashEqual
            | T::PercentEqual
            | T::PlusEqual
            | T::MinusEqual
            | T::AngleBracketAngleBracketLeftEqual
            | T::AngleBracketAngleBracketLeftPipeEqual
            | T::AngleBracketAngleBracketRightEqual
            | T::AmpersandEqual
            | T::CaretEqual
            | T::PipeEqual
            | T::AsteriskPercentEqual
            | T::PlusPercentEqual
            | T::MinusPercentEqual
            | T::AsteriskPipeEqual
            | T::PlusPipeEqual
            | T::MinusPipeEqual
            | T::Equal
    )
}

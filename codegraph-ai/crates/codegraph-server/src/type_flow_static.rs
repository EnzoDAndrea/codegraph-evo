// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the static evaluator of the common pass for
//! the languages that choose a member by the static types of the call: C#, Kotlin and Java (for Java only on the sites
//! the older rules leave open). Everything is read from the source: the declaration a name is bound to at a point
//! (patterns, `out var`, destructuring, lambda parameters, resources, smart casts included: a construct that binds the
//! name always hides an outer one, typed or not), the signatures of the candidates, generic arguments, supertypes.
//! Overloads are chosen as the language does (applicability by count, name, default, variable and lambda arguments and
//! by type, then the most specific one); when two candidates remain possible the call stays open.
//! The standard libraries are declared in `static_lib/`, in the syntax of each language: a call that a library member
//! takes is never linked, and its result types the rest of the chain.
#[path = "type_flow_static_calls.rs"]
mod calls;
#[path = "type_flow_static_names.rs"]
mod names;
#[path = "type_flow_static_review.rs"]
mod review;
#[path = "type_flow_static_members.rs"]
mod members;

use super::{parse_bytes, text, Decision, Family, Source};
pub(super) use review::{decide_all, reopen};
use crate::watcher::{csharp_bindings, kotlin_bindings};
use codegraph::{CodeGraph, NodeId, NodeType};
use codegraph_parser_api::tree_sitter::Node;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const FILES: usize = 96;
const MAX_DEPTH: usize = 90;
const FUEL: u32 = 60_000;
const LIB: &str = "<lib>";

/// A static type.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum T {
    Unknown,
    Null,
    /// A class of the repository or of the declared library, with its arguments.
    Cls(usize, Vec<T>),
    /// A type name used as a value.
    Static(usize),
    /// Another type: a primitive or a class declared nowhere here.
    Ext(String, Vec<T>),
    Tup(Vec<T>, Vec<String>),
    /// A function type: receiver, parameters, result.
    Fun(Option<Box<T>>, Vec<T>, Box<T>),
    Var(String),
    Opt(Box<T>),
}

impl T {
    fn known(&self) -> bool {
        match self {
            T::Unknown => false,
            T::Opt(t) => t.known(),
            T::Ext(n, _) => n != NUMBER && n != INTEGRAL,
            _ => true,
        }
    }
    fn bare(self) -> T {
        match self {
            T::Opt(t) => t.bare(),
            t => t,
        }
    }
    fn ext(name: &str) -> T {
        T::Ext(name.to_owned(), Vec::new())
    }
}

/// Type arguments that are not types: a projection (`? extends T`, `out T`; `? super T`, `in T`; `?`, `*`), and one the
/// place of the value still decides (a raw type, `new ArrayList<>()`, `listOf()`).
const OUT: &str = "#out";
const IN: &str = "#in";
const STAR: &str = "#star";
const FREE: &str = "#free";
/// `#some<X>`: an argument a generic call infers. Its place may widen it (`listOf(q)` for a `List<P>`); a variable fixes it.
const SOME: &str = "#some";
/// the result of an arithmetic expression one operand of which has no known type; `INTEGRAL`: of an
/// operator of the integers alone.
const NUMBER: &str = "#number";
const INTEGRAL: &str = "#integral";
/// Stands between the bounds of a type parameter.
const BOUNDS: &str = " & ";
/// First letter of the key of a type parameter the call at hand leaves open.
const LOOSE: char = '?';

fn marker(name: &str, of: Vec<T>) -> T {
    T::Ext(name.to_owned(), of)
}

fn is_marker(t: &T, name: &str) -> bool {
    matches!(t, T::Ext(n, _) if n == name)
}

/// What a type argument gives when a value of it is read.
fn read(t: T) -> T {
    match t {
        T::Ext(n, a) if n == OUT || n == SOME => a.into_iter().next().map_or(T::Unknown, read),
        T::Ext(n, _) if n == IN || n == STAR || n == FREE => T::Unknown,
        T::Opt(t) => match read(*t) {
            T::Unknown => T::Unknown,
            t @ T::Opt(_) => t,
            t => T::Opt(Box::new(t)),
        },
        t => t,
    }
}

/// The type of a variable given a value of type `t`: what the call inferred stands, what it left open is not known.
fn settled(t: &T) -> T {
    let all = |a: &[T]| a.iter().map(settled).collect();
    match t {
        T::Ext(n, a) if n == SOME => a.first().map_or(T::Unknown, settled),
        T::Ext(n, _) if n == FREE || n == NUMBER || n == INTEGRAL => T::Unknown,
        T::Cls(i, a) => T::Cls(*i, all(a)),
        T::Ext(n, a) => T::Ext(n.clone(), all(a)),
        T::Tup(a, n) => T::Tup(all(a), n.clone()),
        T::Fun(r, p, x) => T::Fun(r.as_ref().map(|r| Box::new(settled(r))), all(p), Box::new(settled(x))),
        T::Opt(t) => match settled(t) {
            T::Unknown => T::Unknown,
            t @ T::Opt(_) => t,
            t => T::Opt(Box::new(t)),
        },
        t => t.clone(),
    }
}

type Sub = Vec<(String, T)>;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fit {
    Yes,
    Maybe,
    No,
}

struct File {
    f: Family,
    path: String,
    src: Source,
    types: RefCell<HashMap<usize, T>>,
    hits: RefCell<HashMap<usize, Hit>>,
    /// The lambdas read as a candidate would take them, innermost last.
    trials: RefCell<Vec<Trial>>,
    /// The trials made outside any other: what one found out serves the next time the same delegate is asked.
    tried: RefCell<HashMap<usize, Vec<Trial>>>,
}

/// C#: the type of the body of a lambda depends on the delegate it converts to. While a candidate is tried, what is found out inside
/// the lambda is kept here and not in the file.
struct Trial {
    range: std::ops::Range<usize>,
    place: T,
    types: HashMap<usize, T>,
    hits: HashMap<usize, Hit>,
    /// The trials made inside this one, by the start of their lambda.
    tried: HashMap<usize, Vec<Trial>>,
}

impl File {
    fn root(&self) -> Node<'_> {
        self.src.tree.root_node()
    }
    fn t<'a>(&'a self, n: Node) -> &'a str {
        text(n, &self.src.bytes)
    }

    /// The innermost trial a node belongs to, counted from 1; 0: the file.
    fn layer(trials: &[Trial], n: Node) -> usize {
        trials.iter().rposition(|t| t.range.start <= n.start_byte() && n.end_byte() <= t.range.end).map_or(0, |i| i + 1)
    }

    /// A node tried as a candidate would take it is not the node being decided outside the trial.
    fn busy_key(&self, n: Node) -> usize {
        n.id() ^ Self::layer(&self.trials.borrow(), n) << 56
    }

    fn type_known(&self, n: Node) -> Option<T> {
        let trials = self.trials.borrow();
        match Self::layer(&trials, n) {
            0 => self.types.borrow().get(&n.id()).cloned(),
            i => trials[i - 1].types.get(&n.id()).cloned(),
        }
    }

    fn keep_type(&self, n: Node, t: T) {
        let mut trials = self.trials.borrow_mut();
        match Self::layer(&trials, n) {
            0 => self.types.borrow_mut().insert(n.id(), t),
            i => trials[i - 1].types.insert(n.id(), t),
        };
    }

    fn hit_known(&self, n: Node) -> Option<Hit> {
        let trials = self.trials.borrow();
        match Self::layer(&trials, n) {
            0 => self.hits.borrow().get(&n.id()).cloned(),
            i => trials[i - 1].hits.get(&n.id()).cloned(),
        }
    }

    fn keep_hit(&self, n: Node, h: Hit) {
        let mut trials = self.trials.borrow_mut();
        match Self::layer(&trials, n) {
            0 => self.hits.borrow_mut().insert(n.id(), h),
            i => trials[i - 1].hits.insert(n.id(), h),
        };
    }
}

#[derive(Debug, Clone)]
struct TypeN {
    f: Family,
    id: Option<NodeId>,
    name: String,
    /// (path, start byte) of each declaration.
    parts: Vec<(String, usize)>,
    end: usize,
    outer: Option<usize>,
    lib: bool,
    kt: Vec<(usize, usize)>,
    /// Kotlin `expect` and `actual`: the node of each declaration, with its file, true for the expected one.
    nodes: Vec<(String, NodeId, bool)>,
}

#[derive(Debug, Clone)]
struct FunN {
    id: Option<NodeId>,
    name: String,
    path: String,
    start: usize,
    /// Declared under `#if` (C#).
    conditional: bool,
    /// Declared under `#if` in a namespace of the platform: elsewhere the name is the platform's own (C#).
    polyfill: bool,
}

#[derive(Clone, Debug)]
struct Param {
    name: String,
    ty: T,
    default: bool,
    vararg: bool,
}

#[derive(Clone, Debug)]
struct Sig {
    keys: Vec<String>,
    recv: Option<T>,
    params: Vec<Param>,
    ret: T,
    /// Bytes of the expression a missing result type is read from.
    infer: Option<(usize, usize)>,
    is_static: bool,
    is_abstract: bool,
    is_override: bool,
    private: bool,
    /// Java: without a modifier, for its package alone.
    package: bool,
    /// Kotlin: `expect` declares, `actual` implements; the types of the parameters as written tell one from an overload.
    expect: bool,
    written: String,
    /// Kotlin and C#: `protected`, for the class and its subclasses.
    protected: bool,
    /// Never seen by a call.
    hidden: bool,
    /// C#: `[OverloadResolutionPriority(n)]`.
    priority: i64,
}

#[derive(Clone, Debug, Default)]
struct Field {
    path: String,
    ty: Option<(usize, usize)>,
    init: Option<(usize, usize)>,
    /// An enum constant.
    constant: bool,
    recv: Option<(usize, usize)>,
    /// Kotlin `val x by lazy { … }`.
    delegate: bool,
    /// The value of a constant (`const`, `static final`).
    fixed: Option<(usize, usize)>,
    /// Java `T x[]`.
    array: bool,
}

#[derive(Debug, Default)]
struct Cls {
    kind: &'static str,
    keys: Vec<String>,
    /// How the type varies with each parameter, as declared: `OUT`, `IN`, or "" for neither.
    variance: Vec<&'static str>,
    funs: HashMap<String, Vec<usize>>,
    ctors: Vec<usize>,
    /// The declaration has a primary constructor (or parameters after its name).
    primary: Option<(String, usize)>,
    fields: HashMap<String, Vec<Field>>,
    nested: HashMap<String, usize>,
    companion: Option<usize>,
    inner: bool,
    /// (path, start, end) of the written supertypes.
    supers: Vec<(String, usize, usize)>,
    /// `annotation class`, `@interface`.
    annotation: bool,
    operators: Vec<(String, usize)>,
    indexers: Vec<Field>,
    /// Members under `#if` or unreadable parts.
    partial: bool,
}

#[derive(Debug, Default)]
struct Supers {
    list: Vec<T>,
    /// Supertypes that are not declared here.
    ext: Vec<String>,
}

#[derive(Clone, Debug)]
enum What {
    Fun(usize),
    /// A constructor: the declared one, or the primary/implicit one of the class.
    Ctor(usize, Option<usize>),
}

#[derive(Clone, Debug)]
struct Cand {
    what: What,
    sig: Rc<Sig>,
    sub: Sub,
    depth: usize,
}

#[derive(Clone, Debug)]
enum Hit {
    One(Cand),
    Many(Vec<Cand>),
    /// The value of the call is known, not a declaration it runs (a function value, a delegate).
    Val(T),
    /// a member the language adds to a class (`copy`, a record accessor, `valueOf`), and its value.
    Made(usize, T),
    No,
}

#[derive(Clone)]
struct Arg<'t> {
    name: Option<String>,
    node: Option<Node<'t>>,
    spread: bool,
    trailing: bool,
}

#[derive(Clone)]
enum R<'t> {
    None,
    Expr(Node<'t>, bool),
    Super(Option<Node<'t>>),
    New(Option<Node<'t>>),
    /// `this(…)` / `super(…)` / `base(…)`: true for the superclass.
    Deleg(bool),
    /// `class C : Base(…)`: the written supertype.
    Base(Node<'t>),
}

struct Call<'t> {
    recv: R<'t>,
    name: String,
    args: Vec<Arg<'t>>,
    targs: Vec<Node<'t>>,
}

enum Bind<'t> {
    Ty(T),
    Unknown,
    Local(Node<'t>),
    /// Kotlin: a class or an object declared in a block.
    Type(Node<'t>),
    Class(Node<'t>),
    Top,
}

#[derive(Clone, Debug)]
enum Level {
    Is(T),
    Unknown,
}

/// A type as written.
#[derive(Debug, Clone)]
enum Raw {
    Name(Vec<String>, Vec<Raw>),
    Arr(Box<Raw>),
    Tup(Vec<(Raw, String)>),
    Fun(Option<Box<Raw>>, Vec<Raw>, Box<Raw>),
    Nul(Box<Raw>),
    /// A projection: `OUT`, `IN` with its bound, `STAR`.
    Proj(&'static str, Option<Box<Raw>>),
}

struct RawParser<'x> {
    s: &'x [u8],
    i: usize,
    f: Family,
}

impl RawParser<'_> {
    fn ws(&mut self) {
        while self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1;
        }
    }
    fn eat(&mut self, t: &str) -> bool {
        self.ws();
        let ok = self.s[self.i..].starts_with(t.as_bytes());
        if ok {
            self.i += t.len();
        }
        ok
    }
    fn word(&mut self) -> Option<String> {
        self.ws();
        let start = self.i;
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$' | b'@' | b'`') || *c >= 0x80) {
            self.i += 1;
        }
        let w = std::str::from_utf8(&self.s[start..self.i]).ok()?.trim_matches(['`', '@']).to_owned();
        (!w.is_empty()).then_some(w)
    }
    fn list(&mut self, close: &str) -> Vec<(Raw, String)> {
        let mut out = Vec::new();
        loop {
            if self.eat(close) {
                return out;
            }
            // Kotlin `(name: T)`, Java `? extends T`, variance
            let at = self.i;
            let mut projection = None;
            if self.f == Family::Kotlin {
                if let Some(w) = self.word() {
                    if matches!(w.as_str(), "out" | "in") && self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
                        projection = Some(if w == "in" { IN } else { OUT });
                    } else if !self.eat(":") {
                        self.i = at;
                    }
                } else if self.eat("*") {
                    out.push((Raw::Proj(STAR, None), String::new()));
                    self.eat(",");
                    continue;
                }
            }
            if self.f == Family::Java && self.eat("?") {
                let before = self.i;
                match self.word().as_deref() {
                    Some("extends") => projection = Some(OUT),
                    Some("super") => projection = Some(IN),
                    _ => {
                        self.i = before;
                        out.push((Raw::Proj(STAR, None), String::new()));
                        self.eat(",");
                        continue;
                    }
                }
            }
            let Some(t) = self.ty() else { return out };
            let name = if self.f == Family::CSharp && close == ")" { self.word().unwrap_or_default() } else { String::new() };
            out.push((match projection {
                Some(kind) => Raw::Proj(kind, Some(Box::new(t))),
                None => t,
            }, name));
            if !self.eat(",") && !self.s[self.i.min(self.s.len())..].starts_with(close.as_bytes()) {
                self.ws();
                if !self.s[self.i.min(self.s.len())..].starts_with(close.as_bytes()) {
                    return out;
                }
            }
        }
    }
    fn ty(&mut self) -> Option<Raw> {
        self.ws();
        while self.eat("@") {
            self.word()?;
            while self.eat(".") {
                self.word()?;
            }
            if self.eat("(") {
                let mut d = 1;
                while d > 0 && self.i < self.s.len() {
                    d += match self.s[self.i] {
                        b'(' => 1,
                        b')' => -1,
                        _ => 0,
                    };
                    self.i += 1;
                }
            }
        }
        let mut raw = if self.eat("(") {
            let parts = self.list(")");
            if self.f == Family::Kotlin && self.eat("->") {
                Raw::Fun(None, parts.into_iter().map(|p| p.0).collect(), Box::new(self.ty()?))
            } else if self.f == Family::Kotlin && parts.len() == 1 {
                parts.into_iter().next()?.0
            } else {
                Raw::Tup(parts)
            }
        } else {
            let mut w = self.word()?;
            while matches!(w.as_str(), "suspend" | "final" | "ref" | "readonly" | "scoped" | "out" | "in" | "params" | "vararg" | "this" | "noinline" | "crossinline")
                && self.s.get(self.i).is_some_and(|c| c.is_ascii_whitespace() || *c == b'(')
            {
                if self.f == Family::Kotlin && self.s.get(self.i) == Some(&b'(') {
                    return self.ty();
                }
                w = match self.word() {
                    Some(w) => w,
                    None => return self.ty(),
                };
            }
            if self.f == Family::CSharp && self.eat("::") {
                w = self.word()?;
            }
            let mut segs = vec![w];
            let mut args = Vec::new();
            loop {
                if self.eat("<") {
                    args = self.list(">").into_iter().map(|p| p.0).collect();
                }
                self.ws();
                let at = self.i;
                if self.s.get(self.i) == Some(&b'.') && self.s.get(self.i + 1) != Some(&b'.') {
                    self.i += 1;
                    if self.f == Family::Kotlin && self.eat("(") {
                        let params = self.list(")").into_iter().map(|p| p.0).collect();
                        if !self.eat("->") {
                            return None;
                        }
                        return Some(Raw::Fun(Some(Box::new(Raw::Name(segs, args))), params, Box::new(self.ty()?)));
                    }
                    match self.word() {
                        Some(w) => {
                            segs.push(w);
                            args = Vec::new();
                        }
                        None => {
                            self.i = at;
                            break;
                        }
                    }
                } else {
                    break;
                }
            }
            Raw::Name(segs, args)
        };
        loop {
            if self.eat("?") || self.f == Family::Kotlin && self.eat("!!") {
                raw = Raw::Nul(Box::new(raw));
                if self.f == Family::Kotlin && self.eat(".") {
                    // `T?.() -> R`
                    if self.eat("(") {
                        let params = self.list(")").into_iter().map(|p| p.0).collect();
                        if !self.eat("->") {
                            return None;
                        }
                        return Some(Raw::Fun(Some(Box::new(raw)), params, Box::new(self.ty()?)));
                    }
                    return None;
                }
            } else if self.eat("[") {
                let mut rank = 1;
                while self.eat(",") {
                    rank += 1;
                }
                if !self.eat("]") {
                    return None;
                }
                raw = if rank == 1 { Raw::Arr(Box::new(raw)) } else { Raw::Name(vec![format!("[{rank}]")], vec![raw]) };
            } else if self.eat("...") {
                raw = Raw::Arr(Box::new(raw));
            } else {
                return Some(raw);
            }
        }
    }
}

/// The named children of a node, comments left out (one may stand between any two parts of a chain).
fn named_children<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).filter(|k| !k.is_extra()).collect()
}

fn kid<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    named_children(n).into_iter().find(|c| c.kind() == kind)
}

fn all<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.children(&mut c).collect()
}

fn field<'t>(n: Node<'t>, name: &str) -> Option<Node<'t>> {
    n.child_by_field_name(name)
}

fn is_ident(n: Node) -> bool {
    matches!(n.kind(), "identifier" | "simple_identifier" | "type_identifier")
}

const TYPE_KINDS: &[&str] = &[
    "class_declaration", "interface_declaration", "enum_declaration", "record_declaration", "struct_declaration", "annotation_type_declaration",
    "object_declaration", "companion_object",
];
const FUN_KINDS: &[&str] = &[
    "method_declaration", "constructor_declaration", "compact_constructor_declaration", "function_declaration", "secondary_constructor", "local_function_statement",
    "operator_declaration", "conversion_operator_declaration", "indexer_declaration", "destructor_declaration", "annotation_type_element_declaration",
];
const LAMBDAS: &[&str] = &["lambda_expression", "anonymous_method_expression", "lambda_literal", "anonymous_function"];
/// Kotlin type nodes.
const KT_TYPES: &[&str] = &["user_type", "nullable_type", "function_type", "parenthesized_type", "not_nullable_type"];

/// The call nodes of a site, by family.
pub(super) fn call_kinds(f: Family) -> &'static [&'static str] {
    match f {
        Family::Java => &["method_invocation", "object_creation_expression", "explicit_constructor_invocation"],
        Family::CSharp => &["invocation_expression", "object_creation_expression", "implicit_object_creation_expression", "constructor_initializer"],
        _ => &["call_expression", "infix_expression", "constructor_invocation", "constructor_delegation_call", "enum_entry"],
    }
}

/// The declaration node that starts at `start` (the outermost of the wanted kinds).
fn decl_at<'t>(root: Node<'t>, start: usize, kinds: &[&str]) -> Option<Node<'t>> {
    let mut n = root.descendant_for_byte_range(start, start + 1)?;
    let mut best = None;
    loop {
        if n.start_byte() != start {
            return best;
        }
        if kinds.contains(&n.kind()) {
            best = Some(n);
        }
        n = match n.parent() {
            Some(p) => p,
            None => return best,
        };
    }
}

fn anonymous_class(n: Node) -> bool {
    n.kind() == "object_literal" || n.kind() == "object_creation_expression" && kid(n, "class_body").is_some() || matches!(n.kind(), "enum_entry" | "enum_constant") && kid(n, "class_body").is_some()
}

/// The numeric types: a rank for the wider of two.
fn numeric(name: &str) -> Option<u8> {
    Some(match name {
        "byte" | "sbyte" => 1,
        "short" | "ushort" => 2,
        "char" => 3,
        "int" | "uint" => 4,
        "nint" | "nuint" => 5,
        "long" | "ulong" => 6,
        "float" => 7,
        "double" => 8,
        "decimal" => 9,
        _ => return None,
    })
}

/// The implicit numeric conversions (C# 10.2.3; Java 5.1.2, where `byte` is signed).
fn widens(f: Family, from: &str, to: &str) -> bool {
    let list: &[&str] = match (f, from) {
        (Family::CSharp, "sbyte") => &["short", "int", "nint", "long", "float", "double", "decimal"],
        (Family::CSharp, "byte") => &["short", "ushort", "int", "uint", "nint", "nuint", "long", "ulong", "float", "double", "decimal"],
        (Family::CSharp, "short") => &["int", "nint", "long", "float", "double", "decimal"],
        (Family::CSharp, "ushort") => &["int", "uint", "nint", "nuint", "long", "ulong", "float", "double", "decimal"],
        (Family::CSharp, "char") => &["ushort", "int", "uint", "nint", "nuint", "long", "ulong", "float", "double", "decimal"],
        (Family::CSharp, "int") => &["nint", "long", "float", "double", "decimal"],
        (Family::CSharp, "uint") => &["nuint", "long", "ulong", "float", "double", "decimal"],
        (Family::CSharp, "nint") => &["long", "float", "double", "decimal"],
        (Family::CSharp, "nuint") => &["ulong", "float", "double", "decimal"],
        (Family::CSharp, "long" | "ulong") => &["float", "double", "decimal"],
        (_, "byte") => &["short", "int", "long", "float", "double"],
        (_, "short" | "char") => &["int", "long", "float", "double"],
        (_, "int") => &["long", "float", "double"],
        (_, "long") => &["float", "double"],
        (_, "float") => &["double"],
        _ => &[],
    };
    list.contains(&to)
}

/// The range of an integer type, by its name in the language.
fn range_of(name: &str) -> Option<(i128, i128)> {
    Some(match name {
        "sbyte" => (i8::MIN.into(), i8::MAX.into()),
        "byte" => (0, u8::MAX.into()),
        "short" => (i16::MIN.into(), i16::MAX.into()),
        "ushort" | "char" => (0, u16::MAX.into()),
        "int" | "nint" => (i32::MIN.into(), i32::MAX.into()),
        "uint" | "nuint" => (0, u32::MAX.into()),
        "long" => (i64::MIN.into(), i64::MAX.into()),
        "ulong" => (0, u64::MAX.into()),
        _ => return None,
    })
}

fn boxed(name: &str) -> Option<&'static str> {
    Some(match name {
        "boolean" => "Boolean",
        "byte" => "Byte",
        "short" => "Short",
        "char" => "Character",
        "int" => "Integer",
        "long" => "Long",
        "float" => "Float",
        "double" => "Double",
        _ => return None,
    })
}

/// The primitive a Java class boxes.
fn unboxed(name: &str) -> Option<&'static str> {
    ["boolean", "byte", "short", "char", "int", "long", "float", "double"].into_iter().find(|p| boxed(p) == Some(name))
}

/// C# keywords for library types.
fn csharp_alias(name: &str) -> &str {
    match name {
        "string" => "String",
        "object" => "Object",
        n => n,
    }
}

pub(super) struct World {
    files: RefCell<(Vec<String>, HashMap<String, Option<Rc<File>>>)>,
    /// the bytes the prepared text of each C# file leaves out.
    left_out: RefCell<HashMap<String, Rc<Vec<(usize, usize)>>>>,
    types: RefCell<Vec<Rc<TypeN>>>,
    funs: Vec<FunN>,
    type_at: RefCell<HashMap<(String, usize), usize>>,
    fun_at: HashMap<(String, usize), usize>,
    node_type: HashMap<NodeId, usize>,
    /// Java types by full name; library types by (family, name).
    full: HashMap<(Family, String), Vec<usize>>,
    lib: HashMap<(Family, String, usize), usize>,
    /// Extension functions by name (C#, and the Kotlin library), and the library's other top-level functions.
    /// the classes `protoc` generates: by full name, and the full name of each.
    generated: HashMap<(Family, String), usize>,
    generated_names: HashMap<usize, String>,
    ext: HashMap<(Family, String), Vec<usize>>,
    lib_top: HashMap<(Family, String), Vec<usize>>,
    kt: Option<RefCell<kotlin_bindings::Resolver>>,
    kt_file: HashMap<String, usize>,
    kt_type: HashMap<(usize, usize), usize>,
    kt_fun: HashMap<(usize, usize), usize>,
    cs: Option<csharp_bindings::Index>,
    cls: RefCell<HashMap<usize, Rc<Cls>>>,
    sups: RefCell<HashMap<usize, Rc<Supers>>>,
    sigs: RefCell<HashMap<usize, Option<Rc<Sig>>>>,
    prims: RefCell<HashMap<usize, Rc<Sig>>>,
    /// Bounds of the type parameters: (path, scope start, text).
    bounds: RefCell<HashMap<String, Option<(String, usize, String)>>>,
    heads: RefCell<HashMap<String, Rc<JavaHead>>>,
    /// Declaration nodes by file: (start, end, node), the callers of the operator edges.
    callers: HashMap<String, Vec<(usize, usize, NodeId)>>,
    /// The names of the C# methods of the repository.
    function_names: HashSet<String>,
    busy: RefCell<HashSet<(u8, usize)>>,
    cut: Cell<bool>,
    depth: Cell<usize>,
    fuel: Cell<u32>,
}

/// A function used as a value.
pub(super) struct Reference {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) line: usize,
    pub(super) column: usize,
    pub(super) target: NodeId,
    pub(super) written: String,
}

/// The package and imports of a Java file.
#[derive(Default)]
struct JavaHead {
    package: String,
    names: Vec<String>,
    stars: Vec<String>,
    statics: Vec<String>,
}

fn library(f: Family) -> Vec<(String, String)> {
    let items = include_str!("static_lib/kotlin_items.kt");
    match f {
        Family::Java => vec![(format!("{LIB}.java"), include_str!("static_lib/java.java").to_owned())],
        Family::CSharp => vec![(format!("{LIB}.cs"), include_str!("static_lib/csharp.cs").to_owned())],
        _ => {
            let mut out = vec![
                (format!("{LIB}.kt"), include_str!("static_lib/kotlin.kt").to_owned()),
                (format!("{LIB}j.kt"), include_str!("static_lib/kotlin_java.kt").to_owned()),
            ];
            for (i, (it, o)) in [("Iterable", "List"), ("Sequence", "Sequence"), ("Array", "List")].iter().enumerate() {
                out.push((format!("{LIB}{i}.kt"), items.replace("@IT@", it).replace("@OUT@", o)));
            }
            out
        }
    }
}

impl World {
    pub(super) fn new(graph: &CodeGraph, within: impl Fn(&str) -> bool) -> World {
        let mut w = World {
            files: RefCell::default(),
            left_out: RefCell::default(),
            types: RefCell::default(),
            funs: Vec::new(),
            type_at: RefCell::default(),
            fun_at: HashMap::new(),
            node_type: HashMap::new(),
            full: HashMap::new(),
            lib: HashMap::new(),
            ext: HashMap::new(),
            generated: HashMap::new(),
            generated_names: HashMap::new(),
            lib_top: HashMap::new(),
            kt: None,
            kt_file: HashMap::new(),
            kt_type: HashMap::new(),
            kt_fun: HashMap::new(),
            cs: None,
            cls: RefCell::default(),
            sups: RefCell::default(),
            sigs: RefCell::default(),
            prims: RefCell::default(),
            bounds: RefCell::default(),
            heads: RefCell::default(),
            callers: HashMap::new(),
            function_names: HashSet::new(),
            busy: RefCell::default(),
            cut: Cell::new(false),
            depth: Cell::new(0),
            fuel: Cell::new(FUEL),
        };
        let family = |l: &str| match l {
            "java" => Some(Family::Java),
            "csharp" => Some(Family::CSharp),
            "kotlin" => Some(Family::Kotlin),
            _ => None,
        };
        let mut present: HashSet<Family> = HashSet::new();
        let mut kotlin_nodes: Vec<(NodeId, String, usize, bool)> = Vec::new();
        let mut types: Vec<(NodeId, Family, String, String, usize, usize)> = Vec::new();
        for (id, n) in graph.iter_nodes() {
            let p = &n.properties;
            let Some(path) = p.get_string("path") else { continue };
            let Some(f) = p.get_string("language").and_then(family).or_else(|| (matches!(n.node_type, NodeType::Class | NodeType::Interface) && path.ends_with(".java")).then_some(Family::Java)) else { continue };
            let language = match f {
                Family::Java => "java",
                Family::CSharp => "csharp",
                _ => "kotlin",
            };
            if !within(language) {
                continue;
            }
            present.insert(f);
            if f == Family::Kotlin {
                if n.node_type == NodeType::CodeFile {
                    w.callers.entry(path.to_owned()).or_default().push((0, usize::MAX, id));
                }
                if let Some(d) = p.get_int("kotlin_decl") {
                    kotlin_nodes.push((id, path.to_owned(), d as usize, n.node_type == NodeType::Function));
                }
                continue;
            }
            if n.node_type == NodeType::CodeFile {
                w.callers.entry(path.to_owned()).or_default().push((0, usize::MAX, id));
            }
            let Some(start) = p.get_int("declaration_start_byte").map(|s| s as usize) else { continue };
            let end = p.get_int("declaration_end_byte").unwrap_or(0) as usize;
            let name = p.get_string("name").unwrap_or("").to_owned();
            let delegate = f == Family::CSharp && p.get_string("csharp_declaration_kind") == Some("delegate");
            if matches!(n.node_type, NodeType::Class | NodeType::Interface | NodeType::Function) {
                w.callers.entry(path.to_owned()).or_default().push((start, end, id));
            }
            match n.node_type {
                NodeType::Class | NodeType::Interface => types.push((id, f, name, path.to_owned(), start, end)),
                NodeType::Type if delegate => types.push((id, f, p.get_string("qualified_name").unwrap_or("").to_owned(), path.to_owned(), start, end)),
                NodeType::Function if p.get_bool("is_synthetic") != Some(true) => {
                    let i = w.funs.len();
                    if f == Family::CSharp && p.get_string("csharp_extension_type").is_some() {
                        w.ext.entry((f, name.clone())).or_default().push(i);
                    }
                    if f == Family::CSharp {
                        w.function_names.insert(name.clone());
                    }
                    let conditional = p.get_bool("csharp_conditional") == Some(true) || p.get_bool("csharp_guarded") == Some(true);
                    let polyfill = conditional && p.get_string("parent_class").is_some_and(|q| q.starts_with("System.") || q.starts_with("Microsoft."));
                    w.funs.push(FunN { id: Some(id), name, path: path.to_owned(), start, conditional, polyfill });
                    w.fun_at.insert((path.to_owned(), start), i);
                }
                _ => {}
            }
        }
        types.sort_by(|a, b| (&a.3, a.4, a.0).cmp(&(&b.3, b.4, b.0)));
        if present.contains(&Family::CSharp) {
            w.cs = csharp_bindings::Index::for_flow(graph);
        }
        for (id, f, name, path, start, end) in &types {
            let mut merged = None;
            if let (Family::CSharp, Some(cs)) = (*f, &w.cs) {
                merged = cs.parts(*id).iter().find_map(|p| w.node_type.get(p).copied());
            }
            let i = match merged {
                Some(i) => {
                    let mut all = w.types.borrow_mut();
                    let mut t = (*all[i]).clone();
                    t.parts.push((path.clone(), *start));
                    t.nodes.push((path.clone(), *id, false));
                    all[i] = Rc::new(t);
                    i
                }
                None => w.push_type(TypeN {
                    f: *f,
                    id: Some(*id),
                    name: name.rsplit('.').next().unwrap_or(name).to_owned(),
                    parts: vec![(path.clone(), *start)],
                    end: *end,
                    outer: None,
                    lib: false,
                    kt: Vec::new(),
                    nodes: if *f == Family::CSharp { vec![(path.clone(), *id, false)] } else { Vec::new() },
                }),
            };
            w.node_type.insert(*id, i);
            w.type_at.borrow_mut().insert((path.clone(), *start), i);
            w.full.entry((*f, name.clone())).or_default().push(i);
        }
        if present.contains(&Family::Kotlin) {
            let (resolver, _) = kotlin_bindings::Resolver::from_graph(graph);
            for f in 0..resolver.file_count() {
                w.kt_file.insert(resolver.path(f).to_owned(), f);
            }
            kotlin_nodes.sort();
            // the declarations of one class over the source sets of a multiplatform module
            let mut shared: HashMap<(usize, usize), usize> = HashMap::new();
            let mut expected: HashSet<(usize, usize)> = HashSet::new();
            let mut groups: Vec<(&String, &Vec<(usize, usize)>)> = resolver.duplicates().collect();
            groups.sort();
            let mut joined: HashSet<&str> = HashSet::new();
            for (n, (name, list)) in groups.into_iter().enumerate() {
                let marked: Vec<bool> = list.iter().map(|&(f, d)| {
                    let word = platform_word(&w, resolver.path(f), resolver.decls(f)[d].start);
                    if word == Some("expect") {
                        expected.insert((f, d));
                    }
                    word.is_some()
                }).collect();
                let outer = name.rsplit_once('.').is_some_and(|(o, _)| joined.contains(o));
                if marked.contains(&true) || outer {
                    joined.insert(name);
                    shared.extend(list.iter().map(|d| (*d, n)));
                }
            }
            let mut made: HashMap<usize, usize> = HashMap::new();
            for (id, path, d, function) in &kotlin_nodes {
                let Some(&f) = w.kt_file.get(path) else { continue };
                let Some(decl) = resolver.decls(f).get(*d) else { continue };
                w.callers.entry(path.clone()).or_default().push((decl.start, decl.end, *id));
                if *function {
                    let i = w.funs.len();
                    w.funs.push(FunN { id: Some(*id), name: decl.name.clone(), path: path.clone(), start: decl.start, conditional: false, polyfill: false });
                    w.fun_at.insert((path.clone(), decl.start), i);
                    w.kt_fun.insert((f, *d), i);
                } else {
                    let node = (path.clone(), *id, expected.contains(&(f, *d)));
                    if let Some(&i) = shared.get(&(f, *d)).and_then(|n| made.get(n)) {
                        {
                            let mut all = w.types.borrow_mut();
                            let mut t = (*all[i]).clone();
                            t.parts.push((path.clone(), decl.start));
                            t.kt.push((f, *d));
                            t.nodes.push(node);
                            all[i] = Rc::new(t);
                        }
                        w.kt_type.insert((f, *d), i);
                        w.node_type.insert(*id, i);
                        w.type_at.borrow_mut().insert((path.clone(), decl.start), i);
                        continue;
                    }
                    let i = w.push_type(TypeN {
                        f: Family::Kotlin,
                        id: Some(*id),
                        name: decl.name.clone(),
                        parts: vec![(path.clone(), decl.start)],
                        end: decl.end,
                        outer: None,
                        lib: false,
                        kt: vec![(f, *d)],
                        nodes: vec![node],
                    });
                    if let Some(n) = shared.get(&(f, *d)) {
                        made.insert(*n, i);
                    }
                    w.kt_type.insert((f, *d), i);
                    w.node_type.insert(*id, i);
                    w.type_at.borrow_mut().insert((path.clone(), decl.start), i);
                }
            }
            w.kt = Some(RefCell::new(resolver));
        }
        for f in [Family::Java, Family::CSharp, Family::Kotlin] {
            if present.contains(&f) {
                for (path, source) in library(f) {
                    w.add_library(f, &path, source);
                }
            }
        }
        w.add_generated(&present);
        w.link_outer();
        // only a top-level type is named by its package
        let nested: HashSet<usize> = w.types.borrow().iter().enumerate().filter(|(_, t)| t.outer.is_some()).map(|(i, _)| i).collect();
        for list in w.full.values_mut() {
            list.retain(|i| !nested.contains(i));
        }
        w.full.retain(|_, list| !list.is_empty());
        w
    }

    fn push_type(&self, t: TypeN) -> usize {
        let mut all = self.types.borrow_mut();
        all.push(Rc::new(t));
        all.len() - 1
    }

    fn ty(&self, i: usize) -> Rc<TypeN> {
        self.types.borrow()[i].clone()
    }

    /// The enclosing type of every type, from the source ranges.
    fn link_outer(&self) {
        let mut by_file: HashMap<String, Vec<(usize, usize, usize)>> = HashMap::new();
        for (i, t) in self.types.borrow().iter().enumerate() {
            by_file.entry(t.parts[0].0.clone()).or_default().push((t.parts[0].1, t.end, i));
        }
        let mut all = self.types.borrow_mut();
        for list in by_file.values() {
            for &(start, end, i) in list {
                let outer = list.iter().filter(|&&(s, e, j)| j != i && s <= start && end <= e && (s, e) != (start, end)).min_by_key(|&&(s, e, _)| e - s).map(|x| x.2);
                if outer.is_some() {
                    let mut t = (*all[i]).clone();
                    t.outer = outer;
                    all[i] = Rc::new(t);
                }
            }
        }
    }

    /// the classes generated from the `.proto` files of the repository, unless the repository has them.
    fn add_generated(&mut self, present: &HashSet<Family>) {
        use crate::watcher::{proto_static, proto_types};
        let mut files: Vec<&str> = self.callers.keys().map(String::as_str).collect();
        files.sort_unstable();
        let protos = proto_types::Protos::all(&proto_types::roots(&files));
        if protos.files.is_empty() {
            return;
        }
        for (f, target, path) in [(Family::Java, proto_static::Target::Java, "proto.java"), (Family::Kotlin, proto_static::Target::Kotlin, "proto.kt"),
            (Family::CSharp, proto_static::Target::CSharp, "proto.cs")]
        {
            if !present.contains(&f) {
                continue;
            }
            let made = proto_static::generate(&protos, target);
            self.add_library(f, &format!("{LIB}{path}"), made.source);
            for (full, flat) in made.names {
                if let Some(&i) = self.lib.get(&(f, flat, 0)) {
                    self.generated_names.insert(i, full.clone());
                    self.generated.insert((f, full), i);
                }
            }
        }
    }

    /// The generated class with the full name `full`.
    fn generated(&self, f: Family, full: &str) -> Option<usize> {
        self.generated.get(&(f, full.to_owned())).copied()
    }

    fn add_library(&mut self, f: Family, path: &str, source: String) {
        let Some(src) = parse_bytes(f, source.into_bytes()) else { return };
        let file = Rc::new(File { f, path: path.to_owned(), src, types: RefCell::default(), hits: RefCell::default(), trials: RefCell::default(), tried: RefCell::default() });
        let mut stack = vec![(file.root(), None::<String>, 0usize)];
        while let Some((n, class, depth)) = stack.pop() {
            let mut inside = class.clone();
            if TYPE_KINDS.contains(&n.kind()) {
                let name = field(n, "name").or_else(|| kid(n, "type_identifier")).map(|x| file.t(x).to_owned()).unwrap_or_default();
                let arity = self.type_params(&file, n).len();
                let i = self.push_type(TypeN { f, id: None, name: name.clone(), parts: vec![(path.to_owned(), n.start_byte())], end: n.end_byte(), outer: None, lib: true, kt: Vec::new(), nodes: Vec::new() });
                self.type_at.borrow_mut().insert((path.to_owned(), n.start_byte()), i);
                self.lib.entry((f, name.clone(), if f == Family::CSharp { arity } else { 0 })).or_insert(i);
                inside = Some(name);
            } else if FUN_KINDS.contains(&n.kind()) {
                let name = field(n, "name").or_else(|| kid(n, "simple_identifier")).map(|x| file.t(x).to_owned()).unwrap_or_default();
                let i = self.funs.len();
                self.funs.push(FunN { id: None, name: name.clone(), path: path.to_owned(), start: n.start_byte(), conditional: false, polyfill: false });
                self.fun_at.insert((path.to_owned(), n.start_byte()), i);
                let extension = match f {
                    Family::CSharp => field(n, "parameters").is_some_and(|p| file.t(p).starts_with("(this ")),
                    _ => class.is_none() && named_children(n).iter().take_while(|c| c.kind() != "simple_identifier").any(|c| KT_TYPES.contains(&c.kind())),
                };
                if extension {
                    self.ext.entry((f, name)).or_default().push(i);
                } else if class.is_none() {
                    self.lib_top.entry((f, name)).or_default().push(i);
                }
                continue;
            }
            for c in named_children(n) {
                stack.push((c, inside.clone(), depth + 1));
            }
        }
        self.files.borrow_mut().1.insert(path.to_owned(), Some(file.clone()));
        drop(file);
    }

    /// a C# file read again is not prepared again: the bytes its text leaves out are remembered.
    fn csharp_source(&self, path: &str) -> Option<Source> {
        let known = self.left_out.borrow().get(path).cloned();
        let Some(ranges) = known else {
            let original = std::fs::read(path).ok()?;
            let src = super::parse(Family::CSharp, path)?;
            let mut ranges: Vec<(usize, usize)> = Vec::new();
            if original.len() == src.bytes.len() {
                for (i, _) in original.iter().zip(&src.bytes).enumerate().filter(|(_, (a, b))| a != b) {
                    match ranges.last_mut() {
                        Some((_, end)) if *end == i => *end = i + 1,
                        _ => ranges.push((i, i + 1)),
                    }
                }
                self.left_out.borrow_mut().insert(path.to_owned(), Rc::new(ranges));
            }
            return Some(src);
        };
        let mut bytes = std::fs::read(path).ok()?;
        for &(from, to) in ranges.iter() {
            bytes.get_mut(from..to)?.fill(b' ');
        }
        super::parse_as(Family::CSharp, bytes, false)
    }

    fn file(&self, path: &str) -> Option<Rc<File>> {
        if let Some(known) = self.files.borrow().1.get(path) {
            return known.clone();
        }
        let f = match path.rsplit('.').next()? {
            "java" => Family::Java,
            "cs" => Family::CSharp,
            "kt" | "kts" => Family::Kotlin,
            _ => return None,
        };
        let made = (if f == Family::CSharp { self.csharp_source(path) } else { super::parse(f, path) }).map(|src| Rc::new(File { f, path: path.to_owned(), src, types: RefCell::default(), hits: RefCell::default(), trials: RefCell::default(), tried: RefCell::default() }));
        let mut files = self.files.borrow_mut();
        if files.0.len() >= FILES {
            // only files no evaluation holds: the results kept in a file name its nodes
            if let Some(i) = files.0.iter().position(|p| files.1.get(p).and_then(Option::as_ref).is_none_or(|r| Rc::strong_count(r) == 1)) {
                let old = files.0.remove(i);
                files.1.remove(&old);
            }
        }
        files.0.push(path.to_owned());
        files.1.insert(path.to_owned(), made.clone());
        made
    }

    /// the reading of a C# file that shows the branches of `#if` groups its main text leaves out.
    fn reading(&self, path: &str, branch: usize) -> Option<Rc<File>> {
        if branch == 0 {
            return self.file(path);
        }
        let key = format!("{path}#{branch}");
        if let Some(known) = self.files.borrow().1.get(&key) {
            return known.clone();
        }
        let source = std::fs::read_to_string(path).ok();
        let made = source.and_then(|s| codegraph_csharp::alternative_text(&s, branch)).and_then(|t| super::parse_as(Family::CSharp, t.into_bytes(), false))
            .map(|src| Rc::new(File { f: Family::CSharp, path: path.to_owned(), src, types: RefCell::default(), hits: RefCell::default(), trials: RefCell::default(), tried: RefCell::default() }));
        self.files.borrow_mut().1.insert(key, made.clone());
        made
    }

    /// Runs `f` unless the same question is already being answered.
    fn guard<X>(&self, kind: u8, key: usize, none: X, f: impl FnOnce() -> X) -> X {
        if self.depth.get() >= MAX_DEPTH || self.fuel.get() == 0 || !self.busy.borrow_mut().insert((kind, key)) {
            self.cut.set(true);
            return none;
        }
        self.fuel.set(self.fuel.get() - 1);
        self.depth.set(self.depth.get() + 1);
        let out = f();
        self.depth.set(self.depth.get() - 1);
        self.busy.borrow_mut().remove(&(kind, key));
        out
    }

    // --- types as written ---------------------------------------------------------------------------------------

    /// The type parameters a declaration declares: (name, bound as written).
    fn type_params(&self, file: &File, n: Node) -> Vec<(String, Option<String>)> {
        let mut out: Vec<(String, Option<String>)> = Vec::new();
        for list in named_children(n).into_iter().filter(|c| matches!(c.kind(), "type_parameters" | "type_parameter_list")) {
            for p in named_children(list).into_iter().filter(|p| p.kind() == "type_parameter") {
                let kids = named_children(p);
                let Some(name) = field(p, "name").or_else(|| kids.iter().copied().find(|k| is_ident(*k))) else { continue };
                // every bound counts, the first one first
                let bounds: Vec<&str> = match kids.iter().find(|k| k.kind() == "type_bound") {
                    Some(b) => named_children(*b).into_iter().map(|b| file.t(b)).collect(),
                    None => kids.iter().filter(|k| KT_TYPES.contains(&k.kind())).map(|b| file.t(*b)).collect(),
                };
                out.push((file.t(name).to_owned(), (!bounds.is_empty()).then(|| bounds.join(BOUNDS))));
            }
        }
        for c in named_children(n) {
            match c.kind() {
                "type_parameter_constraints_clause" => {
                    let kids = named_children(c);
                    let Some(name) = kids.iter().find(|k| k.kind() == "identifier") else { continue };
                    let bounds: Vec<&str> = kids.iter().filter(|k| k.kind() == "type_parameter_constraint").filter_map(|k| field(*k, "type")).map(|b| file.t(b)).collect();
                    if let (Some(p), false) = (out.iter_mut().find(|(x, _)| x == file.t(*name)), bounds.is_empty()) {
                        p.1 = Some(bounds.join(BOUNDS));
                    }
                }
                "type_constraints" => {
                    for k in named_children(c) {
                        let parts = named_children(k);
                        let (Some(name), Some(b)) = (parts.iter().find(|x| x.kind() == "type_identifier"), parts.iter().find(|x| KT_TYPES.contains(&x.kind()))) else { continue };
                        if let Some(p) = out.iter_mut().find(|(x, _)| x == file.t(*name)) {
                            let more = file.t(*b);
                            p.1 = Some(p.1.take().map_or_else(|| more.to_owned(), |known| [&known, more].join(BOUNDS)));
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// The declared variance of each type parameter (C#, Kotlin; Java declares none).
    fn variances(&self, file: &File, n: Node) -> Vec<&'static str> {
        named_children(n).into_iter().filter(|c| matches!(c.kind(), "type_parameters" | "type_parameter_list")).flat_map(named_children)
            .filter(|p| p.kind() == "type_parameter")
            .map(|p| match file.t(p).split_whitespace().find(|w| matches!(*w, "out" | "in") && file.f != Family::Java) {
                Some("out") => OUT,
                Some(_) => IN,
                None => "",
            }).collect()
    }

    fn key(&self, file: &File, n: Node, name: &str, bound: Option<String>) -> String {
        // the parts of one type (C# `partial`, Kotlin `expect` and `actual`) have the same parameters
        let of = TYPE_KINDS.contains(&n.kind()).then(|| self.type_of_decl(file, n)).flatten().map(|i| self.ty(i).parts[0].clone());
        let (path, start) = of.unwrap_or_else(|| (file.path.clone(), n.start_byte()));
        let key = format!("{name}#{start}#{path}");
        let mut bounds = self.bounds.borrow_mut();
        let known = bounds.entry(key.clone()).or_default();
        if known.is_none() {
            *known = bound.map(|b| (file.path.clone(), n.start_byte(), b));
        }
        key
    }

    fn keys_of(&self, file: &File, n: Node) -> Vec<String> {
        self.type_params(file, n).into_iter().map(|(name, b)| self.key(file, n, &name, b)).collect()
    }

    /// The bound of a type parameter.
    fn bound(&self, key: &str) -> T {
        let Some(Some((path, start, written))) = self.bounds.borrow().get(key).cloned() else { return T::Unknown };
        let Some(file) = self.file(&path) else { return T::Unknown };
        let at = decl_at(file.root(), start, TYPE_KINDS).or_else(|| decl_at(file.root(), start, FUN_KINDS)).unwrap_or(file.root());
        self.guard(9, start ^ key.len() << 32, T::Unknown, || self.written(&file, at, written.split(BOUNDS).next().unwrap_or("")))
    }

    /// every bound of a type parameter (`T extends A & B`, `where T : A, B`).
    fn bounds_of(&self, key: &str) -> Vec<T> {
        let Some(Some((path, start, written))) = self.bounds.borrow().get(key).cloned() else { return Vec::new() };
        if !written.contains(BOUNDS) {
            return vec![self.bound(key)];
        }
        let Some(file) = self.file(&path) else { return Vec::new() };
        let at = decl_at(file.root(), start, TYPE_KINDS).or_else(|| decl_at(file.root(), start, FUN_KINDS)).unwrap_or(file.root());
        written.split(BOUNDS).enumerate().map(|(i, b)| self.guard(9, start ^ (key.len() + i) << 32, T::Unknown, || self.written(&file, at, b))).collect()
    }

    fn written(&self, file: &File, at: Node, written: &str) -> T {
        let Some(raw) = (RawParser { s: written.as_bytes(), i: 0, f: file.f }).ty() else { return T::Unknown };
        self.raw(file, at, &raw)
    }

    fn type_node(&self, file: &File, n: Node) -> T {
        if n.kind() == "implicit_type" {
            return T::Unknown;
        }
        self.written(file, n, file.t(n))
    }

    fn array(&self, f: Family, of: T) -> T {
        match self.lib.get(&(f, if f == Family::Kotlin { "Array" } else { "ArrayOf" }.to_owned(), usize::from(f == Family::CSharp))) {
            Some(&i) => T::Cls(i, vec![of]),
            None => T::Ext("[]".to_owned(), vec![of]),
        }
    }

    fn lib_type(&self, f: Family, name: &str, args: Vec<T>) -> T {
        match self.lib.get(&(f, name.to_owned(), if f == Family::CSharp { args.len() } else { 0 })) {
            Some(&i) => T::Cls(i, args),
            None => T::Ext(name.to_owned(), args),
        }
    }

    fn raw(&self, file: &File, at: Node, raw: &Raw) -> T {
        let f = file.f;
        match raw {
            Raw::Proj(kind, of) => marker(kind, of.iter().map(|t| self.raw(file, at, t)).collect()),
            Raw::Arr(e) => self.array(f, self.raw(file, at, e)),
            Raw::Nul(e) => match self.raw(file, at, e) {
                T::Unknown => T::Unknown,
                t @ T::Opt(_) => t,
                // C# `string?` is `string` to the overload rules; `int?` is another type
                t if f == Family::CSharp && !matches!(&t, T::Ext(n, _) if numeric(n).is_some() || n == "bool") && !matches!(&t, T::Cls(i, _) if matches!(self.cls(*i).kind, "struct" | "enum")) => t,
                t => T::Opt(Box::new(t)),
            },
            Raw::Tup(parts) => T::Tup(parts.iter().map(|p| self.raw(file, at, &p.0)).collect(), parts.iter().map(|p| p.1.clone()).collect()),
            Raw::Fun(r, ps, ret) => T::Fun(r.as_ref().map(|r| Box::new(self.raw(file, at, r))), ps.iter().map(|p| self.raw(file, at, p)).collect(), Box::new(self.raw(file, at, ret))),
            Raw::Name(segs, args) => {
                if segs[0].starts_with('[') {
                    return T::Ext(segs[0].clone(), args.iter().map(|a| self.raw(file, at, a)).collect());
                }
                if segs.len() == 1 {
                    let name = segs[0].as_str();
                    let mut n = Some(at);
                    while let Some(x) = n {
                        if TYPE_KINDS.contains(&x.kind()) || FUN_KINDS.contains(&x.kind()) || matches!(x.kind(), "type_alias" | "property_declaration" | "delegate_declaration") {
                            if let Some((_, b)) = self.type_params(file, x).into_iter().find(|(p, _)| p == name) {
                                return T::Var(self.key(file, x, name, b));
                            }
                        }
                        n = x.parent();
                    }
                    if matches!(name, "var" | "dynamic" | "val") {
                        return T::Unknown;
                    }
                }
                let args: Vec<T> = args.iter().map(|a| self.raw(file, at, a)).collect();
                self.named(file, at, segs, args)
            }
        }
    }

    /// The type a (possibly qualified) name written at `at` names.
    fn named(&self, file: &File, at: Node, segs: &[String], args: Vec<T>) -> T {
        let f = file.f;
        let last = segs.last().unwrap().as_str();
        let made = |i: usize, args: Vec<T>| -> T {
            let n = self.cls(i).keys.len();
            let mut args = args;
            // a raw type, `ArrayList()`: the arguments are not written
            args.resize(n, marker(FREE, Vec::new()));
            T::Cls(i, args)
        };
        if file.path.starts_with(LIB) {
            if f == Family::CSharp {
                if let Some(t) = self.delegate(last, &args) {
                    return t;
                }
            }
            return match self.lib_type(f, if f == Family::CSharp { csharp_alias(last) } else { last }, args) {
                T::Cls(i, args) => made(i, args),
                t => t,
            };
        }
        match f {
            Family::CSharp => {
                if segs.len() == 1 && (numeric(last).is_some() || matches!(last, "bool" | "void" | "nint" | "nuint")) {
                    return T::ext(last);
                }
                let written = format!("{}{}", segs.join("."), match args.len() { 0 => String::new(), n => format!("<{}>", ",".repeat(n - 1)) });
                let within = self.class_around(file, at).and_then(|i| self.node_for(i, &file.path));
                match self.cs.as_ref().map(|c| c.type_name(&file.path, within, &written)) {
                    Some(csharp_bindings::TypeName::Class(ids)) => match ids.iter().find_map(|id| self.node_type.get(id)) {
                        Some(&i) => made(i, args),
                        None => T::Unknown,
                    },
                    Some(csharp_bindings::TypeName::External) => {
                        if !self.generated.is_empty() && args.is_empty() {
                            let names = self.cs.as_ref().map(|c| c.outside_names(&file.path, within, &segs.join("."))).unwrap_or_default();
                            if let Some(i) = names.iter().find_map(|n| self.generated(f, n)) {
                                return made(i, args);
                            }
                        }
                        if let Some(t) = self.delegate(last, &args) {
                            return t;
                        }
                        if last == "Nullable" && args.len() == 1 {
                            return T::Opt(Box::new(args.into_iter().next().unwrap()));
                        }
                        let keyword = match last {
                            "SByte" => "sbyte",
                            "Byte" => "byte",
                            "Int16" => "short",
                            "UInt16" => "ushort",
                            "Int32" => "int",
                            "UInt32" => "uint",
                            "IntPtr" => "nint",
                            "UIntPtr" => "nuint",
                            "Int64" => "long",
                            "UInt64" => "ulong",
                            "Single" => "float",
                            "Double" => "double",
                            "Decimal" => "decimal",
                            "Boolean" => "bool",
                            "Char" => "char",
                            "Void" => "void",
                            other => other,
                        };
                        if keyword != last {
                            return T::ext(keyword);
                        }
                        self.lib_type(f, csharp_alias(last), args)
                    }
                    _ => T::Unknown,
                }
            }
            Family::Kotlin => {
                let (Some(kt), Some(&kf)) = (&self.kt, self.kt_file.get(&file.path)) else { return T::Unknown };
                // a class declared in a block before the place
                let mut child = at;
                while let Some(x) = child.parent() {
                    if x.kind() == "statements" {
                        let mut before = named_children(x).into_iter().take_while(|s| s.start_byte() <= child.start_byte());
                        if let Some(i) = before.find(|s| TYPE_KINDS.contains(&s.kind()) && kid(*s, "type_identifier").is_some_and(|m| file.t(m) == segs[0])).and_then(|s| self.type_of_decl(file, s)) {
                            return segs[1..].iter().try_fold(i, |i, s| self.nested(i, s)).map_or(T::Unknown, |i| made(i, args));
                        }
                    }
                    child = x;
                }
                let scope = self.class_around(file, at).and_then(|i| self.ty(i).kt.iter().find(|k| k.0 == kf).map(|k| k.1));
                let found = kt.borrow_mut().type_name(kf, scope, segs);
                match found {
                    kotlin_bindings::TypeName::Class(d) => self.kt_type.get(&d).map_or(T::Unknown, |&i| made(i, args)),
                    // one class with `expect` and `actual` declarations, else the one of the nearest source set
                    kotlin_bindings::TypeName::Many(list) => {
                        let types: Vec<(usize, u8)> = list.iter().filter_map(|d| self.kt_type.get(d)).map(|&i| (i, self.ty(i).nodes.iter().map(|(p, _, e)| distance(&file.path, p, *e)).min().unwrap_or(9))).collect();
                        let near = types.iter().map(|x| x.1).min().unwrap_or(9);
                        let mut found: Vec<usize> = types.iter().filter(|x| x.1 == near).map(|x| x.0).collect();
                        found.dedup();
                        if let [i] = found.as_slice() { made(*i, args) } else { T::Unknown }
                    }
                    kotlin_bindings::TypeName::Alias((g, i)) => {
                        let (path, start) = {
                            let kt = kt.borrow();
                            (kt.path(g).to_owned(), kt.decls(g)[i].start)
                        };
                        let Some(target) = self.file(&path) else { return T::Unknown };
                        let Some(alias) = decl_at(target.root(), start, &["type_alias"]) else { return T::Unknown };
                        let Some(ty) = named_children(alias).into_iter().find(|c| KT_TYPES.contains(&c.kind())) else { return T::Unknown };
                        let sub: Sub = self.keys_of(&target, alias).into_iter().zip(args).collect();
                        let t = self.guard(8, alias.id(), T::Unknown, || self.type_node(&target, ty));
                        subst(&t, &sub)
                    }
                    kotlin_bindings::TypeName::External(path) => {
                        if !self.generated.is_empty() {
                            let found = self.generated(f, &path).or_else(|| {
                                // (a name a star import brings)
                                (!path.contains('.') || segs.len() > 1 && path == segs.join(".")).then(|| {
                                    let source = String::from_utf8_lossy(&file.src.bytes);
                                    source.lines().filter_map(|l| l.trim().strip_prefix("import ")?.trim().strip_suffix(".*"))
                                        .chain(source.lines().filter_map(|l| l.trim().strip_prefix("package ")).map(|p| p.trim().trim_end_matches(';')))
                                        .find_map(|p| self.generated(f, &format!("{p}.{path}")))
                                }).flatten()
                            });
                            if let Some(i) = found {
                                return made(i, args);
                            }
                        }
                        let std = !path.contains('.') || ["kotlin.", "java.", "javax."].iter().any(|p| path.starts_with(p));
                        let simple = match last {
                            "Object" if path.starts_with("java.lang.") => "Any",
                            "WildcardType" if path.starts_with("javax.") => "ModelWildcardType",
                            "TypeVariable" if path.starts_with("javax.") => "ModelTypeVariable",
                            _ => last,
                        };
                        // `Map.Entry`
                        if std {
                            match self.lib_type(f, simple, args) {
                                T::Cls(i, args) => made(i, args),
                                T::Ext(_, args) => T::Ext(path, args),
                                t => t,
                            }
                        } else {
                            T::Ext(path, args)
                        }
                    }
                    kotlin_bindings::TypeName::Unknown => T::Unknown,
                }
            }
            _ => {
                if segs.len() == 1 && (boxed(last).is_some() || last == "void") {
                    return T::ext(last);
                }
                match self.java_type(file, at, segs) {
                    T::Cls(i, _) => made(i, args),
                    T::Ext(n, _) => T::Ext(n, args),
                    t => t,
                }
            }
        }
    }

    /// C# delegate types of the framework as function types.
    fn delegate(&self, name: &str, args: &[T]) -> Option<T> {
        Some(match (name, args.len()) {
            ("Func", n) if n > 0 => T::Fun(None, args[..n - 1].to_vec(), Box::new(args[n - 1].clone())),
            ("Action", _) => T::Fun(None, args.to_vec(), Box::new(T::ext("void"))),
            ("Predicate", 1) => T::Fun(None, args.to_vec(), Box::new(T::ext("bool"))),
            ("Comparison", 1) => T::Fun(None, vec![args[0].clone(), args[0].clone()], Box::new(T::ext("int"))),
            ("Converter", 2) => T::Fun(None, vec![args[0].clone()], Box::new(args[1].clone())),
            _ => return None,
        })
    }

    fn head(&self, file: &File) -> Rc<JavaHead> {
        if let Some(h) = self.heads.borrow().get(&file.path) {
            return h.clone();
        }
        let mut h = JavaHead::default();
        for c in named_children(file.root()) {
            let squash = |t: &str| t.chars().filter(|c| !c.is_whitespace()).collect::<String>();
            match c.kind() {
                "package_declaration" => h.package = named_children(c).into_iter().rev().find(|x| matches!(x.kind(), "identifier" | "scoped_identifier")).map(|x| squash(file.t(x))).unwrap_or_default(),
                "import_declaration" => {
                    let Some(path) = named_children(c).into_iter().find(|x| matches!(x.kind(), "identifier" | "scoped_identifier")).map(|x| squash(file.t(x))) else { continue };
                    let star = kid(c, "asterisk").is_some();
                    let statics = all(c).iter().any(|x| x.kind() == "static");
                    match (statics, star) {
                        (true, true) => h.statics.push(format!("{path}.*")),
                        (true, false) => h.statics.push(path),
                        (false, true) => h.stars.push(path),
                        (false, false) => h.names.push(path),
                    }
                }
                _ => {}
            }
        }
        let h = Rc::new(h);
        self.heads.borrow_mut().insert(file.path.clone(), h.clone());
        h
    }

    fn java_full(&self, full: &str) -> Option<T> {
        let Some(all) = self.full.get(&(Family::Java, full.to_owned())) else {
            return self.generated(Family::Java, full).map(|i| T::Cls(i, Vec::new()));
        };
        match all.as_slice() {
            [one] => Some(T::Cls(*one, Vec::new())),
            _ => Some(T::Unknown),
        }
    }

    /// The type a full name gives: a top-level type of a package, then the types nested in it.
    fn java_path(&self, full: &str) -> Option<T> {
        let segs: Vec<&str> = full.split('.').collect();
        (1..=segs.len()).find_map(|k| {
            let mut t = self.java_full(&segs[..k].join("."))?;
            for s in &segs[k..] {
                let T::Cls(i, _) = t else { return Some(T::Unknown) };
                t = self.nested(i, s).map_or(T::Unknown, |j| T::Cls(j, Vec::new()));
            }
            Some(t)
        })
    }

    /// The type a Java name written at `at` names (JLS 6.5.5): a local class declared before, a type around the place or a
    /// member type of one, a single-type import, the package, the on-demand imports. A name nothing here declares is outside.
    fn java_type(&self, file: &File, at: Node, segs: &[String]) -> T {
        let first = segs[0].as_str();
        let rest = |t: T, from: usize| -> T {
            let mut t = t;
            for s in &segs[from..] {
                let T::Cls(i, _) = t else { return if matches!(t, T::Ext(..)) { T::ext(&segs.join(".")) } else { T::Unknown } };
                t = match self.nested(i, s) {
                    Some(j) => T::Cls(j, Vec::new()),
                    None => return T::Unknown,
                };
            }
            t
        };
        let mut n = Some(at);
        let mut inside = at;
        while let Some(x) = n {
            if matches!(x.kind(), "block" | "constructor_body" | "switch_block_statement_group") {
                // the scope of a local class starts at its declaration
                for s in named_children(x).into_iter().filter(|s| TYPE_KINDS.contains(&s.kind()) && (s.end_byte() <= inside.start_byte() || s.id() == inside.id())) {
                    if field(s, "name").is_some_and(|m| file.t(m) == first) {
                        return self.type_of_decl(file, s).map_or(T::Unknown, |i| rest(T::Cls(i, Vec::new()), 1));
                    }
                }
            }
            if TYPE_KINDS.contains(&x.kind()) || anonymous_class(x) {
                if let Some(i) = self.type_of_decl(file, x) {
                    if self.ty(i).name == first {
                        return rest(T::Cls(i, Vec::new()), 1);
                    }
                    // the header of a type does not see its own member types
                    let header = field(x, "body").or_else(|| kid(x, "class_body")).is_some_and(|b| b.start_byte() > at.start_byte());
                    if let Some(j) = if header { None } else { self.nested(i, first) } {
                        return rest(T::Cls(j, Vec::new()), 1);
                    }
                }
            }
            inside = x;
            n = x.parent();
        }
        let h = self.head(file);
        let library = |path: &str| -> bool { path.starts_with("java.") || path.starts_with("javax.") };
        // `import static a.B.C` names a member type too
        let named = h.names.iter().find(|p| p.rsplit('.').next() == Some(first));
        let named = named.or_else(|| h.statics.iter().find(|p| p.rsplit('.').next() == Some(first) && matches!(self.java_path(p), Some(T::Cls(..)))));
        if let Some(full) = named {
            if let Some(t) = self.java_path(full) {
                return rest(t, 1);
            }
            // JSR-330: the one interface of the injection standard with a method
            if matches!(full.as_str(), "javax.inject.Provider" | "jakarta.inject.Provider") {
                return self.lib_type(Family::Java, "InjectProvider", Vec::new());
            }
            return if library(full) { rest(self.java_library(first, full), 1) } else { T::ext(full) };
        }
        let packaged = if h.package.is_empty() { first.to_owned() } else { format!("{}.{first}", h.package) };
        if let Some(t) = self.java_full(&packaged) {
            return rest(t, 1);
        }
        let mut found: Vec<T> = h.stars.iter().chain(h.statics.iter().filter(|p| p.ends_with(".*"))).filter_map(|p| match self.java_path(&format!("{}.{first}", p.trim_end_matches(".*"))) {
            // `import a.B.*` of a class without that member type
            Some(T::Unknown) if self.java_path(p.trim_end_matches(".*")).is_some() => None,
            t => t,
        }).collect();
        found.dedup();
        match found.len() {
            0 => {}
            1 => return rest(found.pop().unwrap(), 1),
            _ => return T::Unknown,
        }
        // `a.b.C`
        if segs.len() > 1 {
            if let Some(t) = self.java_path(&segs.join(".")) {
                return t;
            }
            if library(&segs.join(".")) {
                return self.java_library(segs.last().unwrap(), &segs.join("."));
            }
        }
        let lang = ["Object", "String", "Integer", "Long", "Short", "Byte", "Double", "Float", "Boolean", "Character", "Number", "Class", "Enum", "Record", "Iterable", "Comparable", "CharSequence",
            "Runnable", "ThreadLocal", "AutoCloseable", "Cloneable", "Appendable", "Readable", "System", "Math", "StringBuilder", "StringBuffer", "Throwable", "Exception", "Error", "RuntimeException",
            "AssertionError", "IllegalArgumentException", "IllegalStateException", "UnsupportedOperationException", "NullPointerException", "IndexOutOfBoundsException", "ClassCastException",
            "ArithmeticException", "SecurityException", "NumberFormatException", "InterruptedException", "CloneNotSupportedException", "Thread"].contains(&first);
        if lang {
            return rest(self.lib_type(Family::Java, first, Vec::new()), 1);
        }
        match h.stars.iter().find(|p| library(p) && matches!(self.java_library(first, &format!("{p}.{first}")), T::Cls(..))) {
            Some(p) => rest(self.java_library(first, &format!("{p}.{first}")), 1),
            None => T::ext(first),
        }
    }

    /// A JDK type by its full name: the declared one, unless another package has one of that name (`java.awt.List`).
    fn java_library(&self, simple: &str, full: &str) -> T {
        let package = full.rsplit_once('.').map_or("", |x| x.0);
        let declared = ["java.lang", "java.lang.annotation", "java.lang.reflect", "java.io", "java.math", "java.net", "java.text", "java.time", "java.security", "java.nio", "java.nio.charset"].contains(&package) || package.starts_with("java.util")
            || package.rsplit('.').next().is_some_and(|p| p.chars().next().is_some_and(char::is_uppercase));
        if declared { self.lib_type(Family::Java, simple, Vec::new()) } else { T::ext(full) }
    }

    /// The nested type `name` of a type or of its supertypes.
    fn nested(&self, i: usize, name: &str) -> Option<usize> {
        if let Some(&j) = self.cls(i).nested.get(name) {
            return Some(j);
        }
        if let Some(full) = self.generated_names.get(&i) {
            return self.generated(self.ty(i).f, &format!("{full}.{name}"));
        }
        self.supers(i).list.iter().find_map(|s| match s {
            T::Cls(j, _) if *j != i => self.guard(7, *j, None, || self.nested(*j, name)),
            _ => None,
        })
    }

    // --- declarations --------------------------------------------------------------------------------------------

    /// The type declared by the node `n` (a declaration, an object literal, an anonymous class body).
    fn type_of_decl(&self, file: &File, n: Node) -> Option<usize> {
        let key = (file.path.clone(), n.start_byte());
        if anonymous_class(n) {
            let key = (format!("{}#", file.path), n.start_byte());
            if let Some(&i) = self.type_at.borrow().get(&key) {
                return Some(i);
            }
            let i = self.push_type(TypeN { f: file.f, id: None, name: String::new(), parts: vec![(file.path.clone(), n.start_byte())], end: n.end_byte(), outer: None, lib: false, kt: Vec::new(), nodes: Vec::new() });
            self.type_at.borrow_mut().insert(key, i);
            return Some(i);
        }
        self.type_at.borrow().get(&key).copied()
    }

    /// The innermost named type around a node.
    fn class_around(&self, file: &File, at: Node) -> Option<usize> {
        let mut n = Some(at);
        while let Some(x) = n {
            if TYPE_KINDS.contains(&x.kind()) {
                return self.type_of_decl(file, x);
            }
            n = x.parent();
        }
        None
    }

    fn cls(&self, i: usize) -> Rc<Cls> {
        if let Some(c) = self.cls.borrow().get(&i) {
            return c.clone();
        }
        let t = self.ty(i);
        let mut c = Cls { kind: "class", ..Cls::default() };
        let mut nested = Vec::new();
        for (k, (path, start)) in t.parts.iter().enumerate() {
            let Some(file) = self.file(path) else {
                c.partial = true;
                continue;
            };
            let node = if t.name.is_empty() {
                decl_at(file.root(), *start, &["object_literal", "object_creation_expression", "enum_entry", "enum_constant"])
            } else {
                decl_at(file.root(), *start, TYPE_KINDS).or_else(|| decl_at(file.root(), *start, &["delegate_declaration"]))
            };
            let Some(n) = node else {
                c.partial = true;
                continue;
            };
            if k == 0 {
                c.annotation = n.kind() == "annotation_type_declaration" || kid(n, "modifiers").is_some_and(|m| file.t(m).split_whitespace().any(|w| w == "annotation"));
                c.kind = match n.kind() {
                    "interface_declaration" => "interface",
                    "enum_declaration" => "enum",
                    "record_declaration" => "record",
                    "struct_declaration" => "struct",
                    "delegate_declaration" => "delegate",
                    "object_declaration" | "object_literal" | "enum_entry" | "enum_constant" => "object",
                    "companion_object" => "companion",
                    "class_declaration" if file.f == Family::Kotlin => {
                        let words: Vec<&str> = all(n).iter().map(|x| x.kind()).collect();
                        if words.contains(&"interface") { "interface" } else if words.contains(&"enum") { "enum" } else { "class" }
                    }
                    _ => "class",
                };
            }
            if !t.name.is_empty() {
                let keys = self.keys_of(&file, n);
                if c.keys.is_empty() {
                    c.keys = keys;
                    c.variance = self.variances(&file, n);
                }
            }
            self.read_type(&file, n, &mut c, &mut nested);
        }
        for (name, j, companion) in nested {
            if companion {
                c.companion = Some(j);
            }
            c.nested.insert(name, j);
        }
        let c = Rc::new(c);
        self.cls.borrow_mut().insert(i, c.clone());
        c
    }

    fn read_type(&self, file: &File, n: Node, c: &mut Cls, nested: &mut Vec<(String, usize, bool)>) {
        let f = file.f;
        let range = |n: Node| (n.start_byte(), n.end_byte());
        let push = |c: &mut Cls, name: &str, fd: Field| c.fields.entry(name.to_owned()).or_default().push(Field { path: file.path.clone(), ..fd });
        // supertypes
        for s in named_children(n) {
            match s.kind() {
                "superclass" => c.supers.extend(named_children(s).first().map(|t| (file.path.clone(), t.start_byte(), t.end_byte()))),
                "super_interfaces" | "extends_interfaces" => {
                    for l in named_children(s).into_iter().flat_map(named_children) {
                        c.supers.push((file.path.clone(), l.start_byte(), l.end_byte()));
                    }
                }
                "base_list" => {
                    for b in named_children(s).into_iter().filter(|b| b.kind() != "argument_list") {
                        let t = if b.kind() == "primary_constructor_base_type" { field(b, "type").unwrap_or(b) } else { b };
                        c.supers.push((file.path.clone(), t.start_byte(), t.end_byte()));
                    }
                }
                "delegation_specifier" => {
                    let Some(first) = named_children(s).into_iter().next() else { continue };
                    let t = if matches!(first.kind(), "constructor_invocation" | "explicit_delegation") { kid(first, "user_type").unwrap_or(first) } else { first };
                    c.supers.push((file.path.clone(), t.start_byte(), t.end_byte()));
                }
                _ => {}
            }
        }
        if n.kind() == "object_creation_expression" {
            if let Some(t) = field(n, "type") {
                c.supers.push((file.path.clone(), t.start_byte(), t.end_byte()));
            }
        }
        // primary constructors
        match f {
            Family::Kotlin => {
                if let Some(p) = kid(n, "primary_constructor") {
                    c.primary = Some((file.path.clone(), n.start_byte()));
                    for p in named_children(p).into_iter().filter(|p| p.kind() == "class_parameter" && kid(*p, "binding_pattern_kind").is_some()) {
                        if let Some(name) = kid(p, "simple_identifier") {
                            let ty = named_children(p).into_iter().find(|x| KT_TYPES.contains(&x.kind()));
                            push(c, file.t(name), Field { ty: ty.map(range), ..Field::default() });
                        }
                    }
                }
                c.inner = kid(n, "modifiers").is_some_and(|m| file.t(m).split_whitespace().any(|w| w == "inner"));
            }
            Family::CSharp => {
                if let Some(p) = kid(n, "parameter_list") {
                    c.primary = Some((file.path.clone(), n.start_byte()));
                    for p in named_children(p).into_iter().filter(|p| p.kind() == "parameter") {
                        if let (Some(name), Some(ty)) = (field(p, "name"), field(p, "type")) {
                            push(c, file.t(name), Field { ty: Some(range(ty)), ..Field::default() });
                        }
                    }
                }
            }
            _ => {
                if n.kind() == "record_declaration" {
                    c.primary = Some((file.path.clone(), n.start_byte()));
                    for p in field(n, "parameters").map(named_children).unwrap_or_default() {
                        if let (Some(name), Some(ty)) = (field(p, "name"), field(p, "type")) {
                            push(c, file.t(name), Field { ty: Some(range(ty)), ..Field::default() });
                        }
                    }
                }
            }
        }
        let Some(body) = field(n, "body").or_else(|| named_children(n).into_iter().find(|x| matches!(x.kind(), "class_body" | "enum_class_body"))) else { return };
        let mut stack: Vec<Node> = named_children(body);
        stack.reverse();
        while let Some(m) = stack.pop() {
            match m.kind() {
                "enum_body_declarations" => stack.extend(named_children(m).into_iter().rev()),
                k if k.starts_with("preproc_") => stack.extend(named_children(m).into_iter().rev()),
                "ERROR" => c.partial = true,
                k if TYPE_KINDS.contains(&k) => {
                    let name = field(m, "name").or_else(|| kid(m, "type_identifier")).map(|x| file.t(x).to_owned()).unwrap_or_else(|| "Companion".to_owned());
                    if let Some(j) = self.type_of_decl(file, m) {
                        nested.push((name, j, k == "companion_object"));
                    }
                }
                "enum_constant" | "enum_entry" | "enum_member_declaration" => {
                    if let Some(name) = field(m, "name").or_else(|| kid(m, "simple_identifier")) {
                        push(c, file.t(name), Field { constant: true, ..Field::default() });
                    }
                }
                "operator_declaration" | "conversion_operator_declaration" => c.operators.push((file.path.clone(), m.start_byte())),
                "indexer_declaration" => c.indexers.push(Field { path: file.path.clone(), ty: field(m, "type").map(range), ..Field::default() }),
                k if FUN_KINDS.contains(&k) => {
                    let Some(&i) = self.fun_at.get(&(file.path.clone(), m.start_byte())) else { continue };
                    match k {
                        "constructor_declaration" | "secondary_constructor" => c.ctors.push(i),
                        "compact_constructor_declaration" | "destructor_declaration" => {}
                        _ => {
                            if let Some(name) = field(m, "name").or_else(|| kid(m, "simple_identifier")) {
                                c.funs.entry(file.t(name).to_owned()).or_default().push(i);
                            }
                        }
                    }
                }
                "field_declaration" | "constant_declaration" | "event_field_declaration" if f == Family::Java => {
                    let ty = field(m, "type").map(range);
                    let constant = m.kind() == "constant_declaration" || kid(m, "modifiers").is_some_and(|x| file.t(x).split_whitespace().any(|w| w == "final"));
                    let mut cur = m.walk();
                    for d in m.children_by_field_name("declarator", &mut cur) {
                        if let Some(name) = field(d, "name") {
                            let init = field(d, "value").map(range);
                            push(c, file.t(name), Field { ty, init, fixed: init.filter(|_| constant), array: field(d, "dimensions").is_some(), ..Field::default() });
                        }
                    }
                }
                "field_declaration" | "event_field_declaration" => {
                    let Some(d) = kid(m, "variable_declaration") else { continue };
                    let ty = field(d, "type").map(range);
                    let constant = named_children(m).iter().any(|k| k.kind() == "modifier" && file.t(*k) == "const");
                    for v in named_children(d).into_iter().filter(|v| v.kind() == "variable_declarator") {
                        if let Some(name) = field(v, "name") {
                            let value = calls::last_value(v).filter(|x| constant && x.id() != name.id()).map(range);
                            push(c, file.t(name), Field { ty, fixed: value, ..Field::default() });
                        }
                    }
                }
                "event_declaration" => {
                    if let (Some(name), Some(ty)) = (field(m, "name"), field(m, "type")) {
                        push(c, file.t(name), Field { ty: Some(range(ty)), ..Field::default() });
                    }
                }
                "property_declaration" if f == Family::CSharp => {
                    if let (Some(name), Some(ty)) = (field(m, "name"), field(m, "type")) {
                        push(c, file.t(name), Field { ty: Some(range(ty)), ..Field::default() });
                    }
                }
                "property_declaration" => {
                    if let Some((name, fd)) = self.kotlin_property(file, m) {
                        push(c, &name, fd);
                    }
                }
                _ => {}
            }
        }
    }

    /// A Kotlin property: its name and where its type is read from.
    fn kotlin_property(&self, file: &File, m: Node) -> Option<(String, Field)> {
        let kids = named_children(m);
        let at = kids.iter().position(|k| k.kind() == "variable_declaration")?;
        let v = kids[at];
        let name = kid(v, "simple_identifier")?;
        let range = |n: Node| (n.start_byte(), n.end_byte());
        let ty = named_children(v).into_iter().find(|x| KT_TYPES.contains(&x.kind())).map(range);
        let recv = kids[..at].iter().rev().find(|x| KT_TYPES.contains(&x.kind())).map(|x| range(*x));
        let mut init = None;
        let mut delegate = false;
        for k in &kids[at + 1..] {
            match k.kind() {
                "getter" => {
                    if init.is_none() {
                        init = kid(*k, "function_body").filter(|b| file.t(*b).starts_with('=')).and_then(|b| named_children(b).into_iter().next()).map(range);
                    }
                }
                "setter" | "type_constraints" | "modifiers" => {}
                "property_delegate" => {
                    delegate = true;
                    init = named_children(*k).into_iter().next().map(range);
                }
                _ => init = init.or(Some(range(*k))),
            }
        }
        // the grammar ends the property at a newline: its getter follows as a sibling
        if ty.is_none() && init.is_none() {
            if let Some(g) = m.next_named_sibling().filter(|g| g.kind() == "getter") {
                init = kid(g, "function_body").filter(|b| file.t(*b).starts_with('=')).and_then(|b| named_children(b).into_iter().next()).map(range);
            }
        }
        Some((file.t(name).to_owned(), Field { path: file.path.clone(), ty, init, constant: false, recv, delegate, fixed: None, array: false }))
    }

    /// Whether a supertype declares a member `name` that is not written here: a type of the platform, whose members are known
    /// (`members`). What another library may declare is not known: it does not refuse the link the repository gives.
    fn unseen(&self, i: usize, name: &str) -> bool {
        let f = self.ty(i).f;
        let class = self.cls(i).kind != "interface";
        self.up(i, &[]).0.into_iter().any(|(j, _, _)| {
            // C#: the members of an interface are not members of the class
            let ty = self.ty(j);
            let library = ty.lib && !complete(f, &ty.name) && !(f == Family::CSharp && class && self.cls(j).kind == "interface");
            library && self.platform(f, &ty.name, name) || self.supers(j).ext.iter().any(|e| self.platform(f, e, name))
        })
    }

    /// Whether a type of the platform above a class has a method `name` that takes `count` arguments and that `over` (a method
    /// that overrides one of the count, when it is the only one) does not replace.
    fn outbids(&self, i: usize, name: &str, count: usize, over: Option<usize>) -> bool {
        let f = self.ty(i).f;
        self.up(i, &[]).0.into_iter().any(|(j, _, _)| {
            let ty = self.ty(j);
            let own = (ty.lib && !complete(f, &ty.name)).then(|| ty.name.clone());
            own.into_iter().chain(self.supers(j).ext.iter().cloned()).any(|of| match members::overloads(f, &of, name) {
                Some(list) => list.iter().any(|(n, several, variable)| (*n == count || *variable && count + 1 >= *n) && (*several || *variable || over != Some(*n)))
                    || f == Family::Kotlin && mapped(&of).is_some_and(|l| l.contains(&name)),
                None => false,
            })
        })
    }

    /// Whether the supertype `e`, which is not declared here, may be a `to`.
    fn may_extend(&self, f: Family, e: &str, to: &str) -> bool {
        match members::extends(f, e, to) {
            Some(known) => known,
            // C#: an interface extends no class
            None => f != Family::CSharp || !calls::interface_name(e) || calls::interface_name(to),
        }
    }

    fn platform(&self, f: Family, of: &str, name: &str) -> bool {
        match (f, mapped(of)) {
            // the Kotlin types over a Java one add their own list
            (Family::Kotlin, Some(list)) => list.contains(&name),
            // `forEach` takes a lambda like the extension of the same name: which one runs changes nothing here
            _ => members::overloads(f, of, name).is_some() && !(f == Family::Kotlin && name == "forEach"),
        }
    }

    fn supers(&self, i: usize) -> Rc<Supers> {
        if let Some(s) = self.sups.borrow().get(&i) {
            return s.clone();
        }
        let cut = self.cut.get();
        self.cut.set(false);
        let made = self.guard(6, i, None, || {
            let c = self.cls(i);
            let t = self.ty(i);
            let mut out = Supers::default();
            for (path, start, end) in &c.supers {
                let Some(file) = self.file(path) else { continue };
                let Some(n) = file.root().descendant_for_byte_range(*start, *end) else { continue };
                // the supertypes are looked up outside the class body: a type parameter of the class is in scope
                match self.type_node(&file, n) {
                    s @ T::Cls(..) => out.list.push(s),
                    T::Ext(name, _) => out.ext.push(name),
                    _ => out.ext.push(String::new()),
                }
            }
            // the body of an enumeration constant is a class of the enumeration
            if t.name.is_empty() {
                let (path, start) = &t.parts[0];
                let of = self.file(path).and_then(|file| {
                    let n = decl_at(file.root(), *start, &["enum_entry", "enum_constant"]).filter(|n| anonymous_class(*n))?;
                    self.class_around(&file, n.parent()?)
                });
                out.list.extend(of.map(|e| T::Cls(e, Vec::new())));
            }
            let object = match t.f {
                Family::Kotlin => "Any",
                _ => "Object",
            };
            let implicit: &[&str] = match (t.f, c.kind) {
                (Family::CSharp, "enum") => &["Enum", "Object"],
                (Family::CSharp, "delegate") => &["Delegate"],
                (Family::Java, "record") => &["Record", "Object"],
                (_, "enum") => &["Enum"],
                _ if c.annotation => &["Annotation"],
                _ => &[],
            };
            for name in implicit.iter().copied().chain([object]) {
                if t.lib && (t.name == object || t.name == name) {
                    continue;
                }
                if let Some(&j) = self.lib.get(&(t.f, name.to_owned(), 0)) {
                    let args = if name == "Enum" && t.f != Family::CSharp { vec![T::Cls(i, Vec::new())] } else { Vec::new() };
                    if j != i && !out.list.iter().any(|s| matches!(s, T::Cls(k, _) if *k == j)) {
                        out.list.push(T::Cls(j, args));
                    }
                }
            }
            Some(Rc::new(out))
        });
        let clean = !self.cut.get();
        self.cut.set(cut || self.cut.get());
        match made {
            Some(s) => {
                if clean {
                    self.sups.borrow_mut().insert(i, s.clone());
                }
                s
            }
            None => Rc::new(Supers::default()),
        }
    }

    fn params(&self, file: &File, list: Node) -> Vec<Param> {
        let mut out: Vec<Param> = Vec::new();
        let f = file.f;
        let mut vararg = false;
        let mut pending: Option<Node> = None;
        for c in all(list) {
            match c.kind() {
                "params" => vararg = true,
                "parameter_modifiers" => vararg = file.t(c).split_whitespace().any(|w| w == "vararg"),
                "=" => {
                    if let Some(p) = out.last_mut() {
                        p.default = true;
                    }
                }
                "formal_parameter" => {
                    let Some(name) = field(c, "name") else { continue };
                    let mut ty = field(c, "type").map_or(T::Unknown, |t| self.type_node(file, t));
                    if field(c, "dimensions").is_some() {
                        ty = self.array(f, ty);
                    }
                    out.push(Param { name: file.t(name).to_owned(), ty, default: false, vararg: false });
                }
                "spread_parameter" => {
                    let ty = named_children(c).into_iter().find(|x| !matches!(x.kind(), "modifiers" | "variable_declarator")).map_or(T::Unknown, |t| self.type_node(file, t));
                    let name = kid(c, "variable_declarator").and_then(|v| field(v, "name")).map(|n| file.t(n).to_owned()).unwrap_or_default();
                    out.push(Param { name, ty: self.array(f, ty), default: false, vararg: true });
                }
                "parameter" if f == Family::CSharp => {
                    let Some(name) = field(c, "name") else { continue };
                    let kids = all(c);
                    let is_params = vararg || kids.iter().any(|k| file.t(*k) == "params");
                    let ty = field(c, "type").map_or(T::Unknown, |t| self.type_node(file, t));
                    out.push(Param { name: file.t(name).to_owned(), ty, default: kids.iter().any(|k| k.kind() == "=") || name.next_named_sibling().is_some(), vararg: is_params });
                    vararg = false;
                }
                // C# `params T[] x`: the type and the name are children of the list
                "identifier" if f == Family::CSharp && pending.is_some() => {
                    let ty = self.type_node(file, pending.take().unwrap());
                    out.push(Param { name: file.t(c).to_owned(), ty, default: false, vararg });
                    vararg = false;
                }
                _ if f == Family::CSharp && vararg && c.is_named() => pending = Some(c),
                "implicit_parameter" => out.push(Param { name: file.t(c).to_owned(), ty: T::Unknown, default: false, vararg: false }),
                "parameter" | "class_parameter" => {
                    let kids = named_children(c);
                    let Some(name) = kids.iter().find(|k| k.kind() == "simple_identifier") else { continue };
                    let ty = kids.iter().find(|k| KT_TYPES.contains(&k.kind())).map_or(T::Unknown, |t| self.type_node(file, *t));
                    let vararg_here = vararg || kid(c, "modifiers").is_some_and(|m| file.t(m).split_whitespace().any(|w| w == "vararg"));
                    let ty = if vararg_here { self.array(f, ty) } else { ty };
                    out.push(Param { name: file.t(*name).to_owned(), ty, default: all(c).iter().any(|k| k.kind() == "="), vararg: vararg_here });
                    vararg = false;
                }
                _ => {}
            }
        }
        out
    }

    fn sig(&self, i: usize) -> Option<Rc<Sig>> {
        if let Some(s) = self.sigs.borrow().get(&i) {
            return s.clone();
        }
        let fun = &self.funs[i];
        let made = self.file(&fun.path).and_then(|file| {
            let n = decl_at(file.root(), fun.start, FUN_KINDS)?;
            Some(Rc::new(self.sig_of(&file, n)))
        });
        self.sigs.borrow_mut().insert(i, made.clone());
        made
    }

    fn sig_of(&self, file: &File, n: Node) -> Sig {
        let keys = self.keys_of(file, n);
        let kids = named_children(n);
        let words: Vec<&str> = kids.iter().filter(|k| matches!(k.kind(), "modifiers" | "modifier")).flat_map(|m| file.t(*m).split_whitespace()).collect();
        let has = |w: &str| words.contains(&w);
        let mut sig = Sig {
            keys,
            recv: None,
            params: Vec::new(),
            ret: T::Unknown,
            infer: None,
            is_static: has("static"),
            is_abstract: false,
            is_override: has("override") || has("@Override"),
            // Kotlin: `@Deprecated(…, level = HIDDEN)` takes a declaration out of every call written in the sources
            // C# 19.6.2: an explicit interface member is reached through the interface alone
            hidden: file.f == Family::CSharp && kids.iter().any(|k| k.kind() == "explicit_interface_specifier") || file.f == Family::Kotlin && kids.iter().filter(|k| k.kind() == "modifiers").flat_map(|m| named_children(*m))
                .any(|a| a.kind() == "annotation" && file.t(a).starts_with("@Deprecated") && file.t(a).split(|c: char| !c.is_alphanumeric()).any(|w| w == "HIDDEN")),
            priority: kids.iter().filter(|k| file.f == Family::CSharp && k.kind() == "attribute_list")
                .find_map(|k| file.t(*k).split_once("OverloadResolutionPriority").and_then(|x| x.1.trim_start_matches("Attribute").trim_start().strip_prefix('(')?.split(')').next()?.trim().parse().ok()))
                .unwrap_or(0),
            package: file.f == Family::Java && !["public", "protected", "private"].iter().any(|w| has(w))
                && !n.parent().and_then(|b| b.parent()).is_some_and(|c| matches!(c.kind(), "interface_declaration" | "annotation_type_declaration")),
            // the members of an expected class are expected too
            expect: file.f == Family::Kotlin && (has("expect") || std::iter::successors(n.parent(), |x| x.parent()).filter(|x| TYPE_KINDS.contains(&x.kind()))
                .any(|x| kid(x, "modifiers").is_some_and(|m| named_children(m).iter().any(|k| file.t(*k) == "expect")))),
            written: String::new(),
            protected: file.f != Family::Java && has("protected") && !has("internal"),
            private: match file.f {
                // members are private unless they say otherwise; those of an interface are public
                Family::CSharp => {
                    // (a member may stand under `#if`)
                    let interface = std::iter::successors(n.parent(), |x| x.parent()).find(|x| TYPE_KINDS.contains(&x.kind())).is_some_and(|c| c.kind() == "interface_declaration");
                    has("private") && !has("protected") || !interface && !["public", "internal", "protected"].iter().any(|w| has(w)) && n.kind() != "local_function_statement"
                }
                _ => has("private"),
            },
        };
        match file.f {
            Family::Kotlin => {
                let ps = kids.iter().position(|k| k.kind() == "function_value_parameters");
                let name = kids.iter().position(|k| k.kind() == "simple_identifier").unwrap_or(0);
                sig.params = ps.map(|p| self.params(file, kids[p])).unwrap_or_default();
                let receiver = kids[..name].iter().rev().find(|k| KT_TYPES.contains(&k.kind()));
                sig.recv = receiver.map(|k| self.type_node(file, *k));
                sig.written = receiver.into_iter().copied().chain(ps.into_iter().flat_map(|p| named_children(kids[p])).filter(|p| p.kind() == "parameter").filter_map(|p| named_children(p).into_iter().find(|k| KT_TYPES.contains(&k.kind()))))
                    .map(|k| file.t(k).split_whitespace().collect::<String>()).collect::<Vec<_>>().join(";");
                sig.expect |= self.class_around(file, n).is_some_and(|i| self.ty(i).nodes.iter().any(|(p, _, e)| *e && *p == file.path));
                let after = ps.map_or(&kids[..0], |p| &kids[p + 1..]);
                let body = after.iter().find(|k| k.kind() == "function_body");
                if let Some(r) = after.iter().find(|k| KT_TYPES.contains(&k.kind())) {
                    sig.ret = self.type_node(file, *r);
                } else if let Some(b) = body.filter(|b| file.t(**b).starts_with('=')) {
                    sig.infer = named_children(*b).into_iter().next().map(|e| (e.start_byte(), e.end_byte()));
                } else {
                    sig.ret = self.lib_type(Family::Kotlin, "Unit", Vec::new());
                }
                sig.is_abstract = body.is_none();
            }
            Family::CSharp => {
                sig.params = field(n, "parameters").map(|p| self.params(file, p)).unwrap_or_default();
                sig.ret = field(n, "returns").or_else(|| field(n, "type")).map_or(T::Unknown, |t| self.type_node(file, t));
                if let Some(first) = field(n, "parameters").and_then(|p| kid(p, "parameter")) {
                    if named_children(first).iter().any(|m| m.kind() == "modifier" && file.t(*m) == "this") {
                        sig.recv = sig.params.first().map(|p| p.ty.clone());
                        sig.params.remove(0);
                    }
                }
                sig.is_abstract = field(n, "body").is_none();
            }
            _ => {
                sig.params = field(n, "parameters").map(|p| self.params(file, p)).unwrap_or_default();
                sig.ret = field(n, "type").map_or(T::Unknown, |t| self.type_node(file, t));
                if field(n, "dimensions").is_some() {
                    sig.ret = self.array(Family::Java, sig.ret);
                }
                sig.is_abstract = field(n, "body").is_none() && !has("native") && !has("static");
            }
        }
        sig
    }

    /// The primary (or implicit) constructor of a type.
    fn primary(&self, i: usize) -> Rc<Sig> {
        if let Some(s) = self.prims.borrow().get(&i) {
            return s.clone();
        }
        let c = self.cls(i);
        let mut params = Vec::new();
        let mut private = false;
        if let Some((path, start)) = &c.primary {
            if let Some(file) = self.file(path) {
                if let Some(n) = decl_at(file.root(), *start, TYPE_KINDS) {
                    let list = match file.f {
                        Family::Kotlin => kid(n, "primary_constructor"),
                        Family::CSharp => kid(n, "parameter_list"),
                        _ => field(n, "parameters"),
                    };
                    params = list.map(|l| self.params(&file, l)).unwrap_or_default();
                    private = list.and_then(|l| kid(l, "modifiers")).is_some_and(|m| file.t(m).split_whitespace().any(|w| w == "private"));
                }
            }
        }
        let sig = Rc::new(Sig { keys: Vec::new(), recv: None, params, ret: T::Unknown, infer: None, is_static: false, is_abstract: false, is_override: false, private, package: false, expect: false, written: String::new(), protected: false, hidden: false, priority: 0 });
        self.prims.borrow_mut().insert(i, sig.clone());
        sig
    }

    // --- subtyping -----------------------------------------------------------------------------------------------

    /// The instance type of a class seen from inside it.
    fn this_of(&self, i: usize) -> T {
        T::Cls(i, self.cls(i).keys.iter().map(|k| T::Var(k.clone())).collect())
    }

    fn sub_of(&self, i: usize, args: &[T]) -> Sub {
        self.cls(i).keys.iter().cloned().zip(args.iter().cloned()).collect()
    }

    /// A type and its supertypes, nearest first; the flag says a supertype is not declared here.
    fn up(&self, i: usize, args: &[T]) -> (Vec<(usize, Vec<T>, usize)>, bool) {
        let mut out = vec![(i, args.to_vec(), 0usize)];
        let mut open = false;
        let mut k = 0;
        while k < out.len() && out.len() < 200 {
            let (i, args, d) = out[k].clone();
            k += 1;
            let sub = self.sub_of(i, &args);
            let s = self.supers(i);
            open |= !s.ext.is_empty();
            for t in &s.list {
                if let T::Cls(j, a) = subst(t, &sub) {
                    if !out.iter().any(|(x, _, _)| *x == j) {
                        // the root class is further than any declared one
                        let depth = if self.ty(j).lib && matches!(self.ty(j).name.as_str(), "Any" | "Object") { 1000 } else { d + 1 };
                        out.push((j, a, depth));
                    }
                }
            }
        }
        // the root class last
        let root = |i: usize| self.ty(i).lib && matches!(self.ty(i).name.as_str(), "Any" | "Object");
        // a type stands before all its supertypes: the longest way counts (`E : D1, D2` with `D2 : D1`)
        for _ in 0..32 {
            let mut moved = false;
            for k in 0..out.len() {
                let (i, d) = (out[k].0, out[k].2);
                for t in &self.supers(i).list {
                    let T::Cls(j, _) = t else { continue };
                    if let Some(x) = out.iter_mut().find(|x| x.0 == *j && !root(*j) && x.0 != i && x.2 <= d) {
                        x.2 = d + 1;
                        moved = true;
                    }
                }
            }
            if !moved {
                break;
            }
        }
        out.sort_by_key(|(i, _, d)| if root(*i) { usize::MAX } else { *d });
        (out, open)
    }

    fn view(&self, t: &T, to: usize) -> Option<Vec<T>> {
        let T::Cls(i, args) = t else { return None };
        self.up(*i, args).0.into_iter().find(|(j, _, _)| *j == to).map(|x| x.1)
    }

    fn top(&self, t: &T) -> bool {
        match t {
            T::Cls(i, _) => {
                let n = self.ty(*i);
                n.lib && matches!(n.name.as_str(), "Any" | "Object")
            }
            _ => false,
        }
    }

    fn name_of(&self, t: &T) -> String {
        match t {
            T::Cls(i, _) | T::Static(i) => self.ty(*i).name.clone(),
            T::Ext(n, _) => n.clone(),
            _ => String::new(),
        }
    }

    fn converts(&self, i: usize) -> bool {
        let c = self.cls(i);
        c.operators.iter().any(|(path, start)| self.file(path).is_some_and(|file| decl_at(file.root(), *start, &["conversion_operator_declaration"]).is_some_and(|n| file.t(n).contains("implicit"))))
    }

    /// A type whose values are not references (C#): a type argument or an element of it never varies.
    fn value_type(&self, t: &T) -> bool {
        match t {
            T::Ext(n, _) => numeric(n).is_some() || n == "bool",
            T::Cls(i, _) => matches!(self.cls(*i).kind, "struct" | "enum"),
            T::Opt(_) | T::Tup(..) => true,
            _ => false,
        }
    }

    /// Whether two type arguments are one type.
    fn equal(&self, f: Family, a: &T, b: &T) -> Fit {
        let all = |x: &[T], y: &[T]| -> Fit {
            if x.len() != y.len() {
                return Fit::Maybe;
            }
            worst(x.iter().zip(y).map(|(p, q)| self.equal(f, p, q)))
        };
        match (a, b) {
            (T::Var(x), T::Var(y)) if x == y => Fit::Yes,
            // Java: `int[]` is no `T[]`
            (T::Ext(n, _), T::Var(_)) | (T::Var(_), T::Ext(n, _)) if f == Family::Java && boxed(n).is_some() => Fit::No,
            (T::Ext(n, _), _) if n == FREE => Fit::Yes,
            (_, T::Ext(n, _)) if n == FREE => Fit::Yes,
            (_, T::Var(k)) if k.starts_with(LOOSE) => self.fit(f, a, b, true),
            (T::Var(k), _) if k.starts_with(LOOSE) => self.fit(f, b, a, true),
            (T::Unknown, _) | (_, T::Unknown) => Fit::Maybe,
            (T::Ext(n, _), _) if n == SOME => self.contained(f, a, b, "", false),
            (_, T::Ext(n, _)) if n == SOME => self.contained(f, b, a, "", false),
            (T::Opt(x), T::Opt(y)) => self.equal(f, x, y),
            (T::Opt(_), _) | (_, T::Opt(_)) => Fit::No,
            (T::Cls(i, x), T::Cls(j, y)) if i == j => all(x, y),
            // a type declared nowhere here may be written in several ways
            (T::Ext(n, x), T::Ext(m, y)) => {
                if n.rsplit('.').next() == m.rsplit('.').next() {
                    if x.is_empty() || y.is_empty() { Fit::Yes } else { all(x, y) }
                } else if f != Family::Java && !self.value_type(a) && !self.value_type(b) && ![OUT, IN, STAR].iter().any(|k| n == k || m == k) {
                    Fit::Maybe
                } else {
                    Fit::No
                }
            }
            (T::Cls(i, _), T::Ext(n, _)) | (T::Ext(n, _), T::Cls(i, _)) if n.rsplit('.').next() == Some(self.ty(*i).name.as_str()) => Fit::Maybe,
            (T::Fun(r, p, x), T::Fun(s, q, y)) if r.is_some() == s.is_some() && p.len() == q.len() => {
                let recv = match (r, s) {
                    (Some(r), Some(s)) => self.equal(f, r, s),
                    _ => Fit::Yes,
                };
                worst([recv, all(p, q), self.equal(f, x, y)].into_iter())
            }
            (T::Tup(x, _), T::Tup(y, _)) if x.len() == y.len() => all(x, y),
            _ => Fit::No,
        }
    }

    /// Whether a type argument `p` is contained in the argument `q` of the same type: the same type, or one that varies as the
    /// declaration (`variance`) or the projection says (Java 4.5.1, C# 19.2.3.3, Kotlin's declaration-site variance). `array`: the
    /// value is an array, whose elements vary though the interface does not (C# 10.2.8).
    fn contained(&self, f: Family, p: &T, q: &T, variance: &str, array: bool) -> Fit {
        // a subtype, without boxing or numeric conversion
        let under = |a: &T, b: &T| -> Fit {
            match (f, a, b) {
                (Family::CSharp, _, _) if self.value_type(a) || self.value_type(b) => self.equal(f, a, b),
                // `List<String?>` is no `List<String>`: nothing checks the elements
                (Family::Kotlin, T::Opt(_), b) if !matches!(b, T::Opt(_) | T::Unknown) && !matches!(b, T::Var(k) if k.starts_with(LOOSE)) => Fit::No,
                _ => self.fit(f, a, b, false),
            }
        };
        let inner = |t: &T| -> Option<T> {
            match t {
                T::Ext(_, a) => a.first().cloned(),
                _ => None,
            }
        };
        if is_marker(p, FREE) || is_marker(q, FREE) || is_marker(q, STAR) {
            return Fit::Yes;
        }
        if is_marker(p, SOME) {
            // widened as the place asks
            let x = read(p.clone());
            return match inner(q).filter(|_| is_marker(q, OUT) || is_marker(q, IN) || is_marker(q, SOME)).unwrap_or_else(|| q.clone()) {
                T::Unknown => Fit::Maybe,
                t if is_marker(q, IN) || variance == IN => if under(&t, &x) == Fit::No && under(&x, &t) == Fit::No { Fit::No } else { Fit::Yes },
                t => match under(&x, &t) {
                    // the arguments of the argument are inferred too
                    Fit::No if matches!((&x, &t), (T::Cls(i, _), T::Cls(j, _)) if i == j) => Fit::Maybe,
                    fit => fit,
                },
            };
        }
        if matches!(p, T::Unknown) || matches!(q, T::Unknown) {
            return Fit::Maybe;
        }
        let (out_p, in_p, star_p) = (is_marker(p, OUT), is_marker(p, IN), is_marker(p, STAR));
        if is_marker(q, OUT) || variance == OUT && !is_marker(q, IN) || array {
            let Some(t) = (if is_marker(q, OUT) { inner(q) } else { Some(q.clone()) }) else { return Fit::Maybe };
            return match () {
                _ if self.top(&t) && (star_p || in_p || out_p && f != Family::CSharp) => Fit::Yes,
                _ if in_p => Fit::No,
                // the bound of the parameter may be below
                _ if star_p => Fit::Maybe,
                _ if out_p => inner(p).map_or(Fit::Maybe, |s| under(&s, &t)),
                _ => under(p, &t),
            };
        }
        if is_marker(q, IN) || variance == IN {
            let Some(t) = (if is_marker(q, IN) { inner(q) } else { Some(q.clone()) }) else { return Fit::Maybe };
            return match () {
                _ if star_p || out_p => Fit::No,
                _ if in_p => inner(p).map_or(Fit::Maybe, |s| under(&t, &s)),
                _ => under(&t, p),
            };
        }
        if out_p || in_p || star_p {
            return Fit::No;
        }
        self.equal(f, p, q)
    }

    /// The arguments of two views of the class `i`.
    fn arguments_fit(&self, f: Family, i: usize, given: &[T], wanted: &[T], array: bool) -> Fit {
        let c = self.cls(i);
        // `*` and `?` of a parameter without a bound: anything
        let top = self.lib_type(f, if f == Family::Kotlin { "Any" } else { "Object" }, Vec::new());
        let any = marker(OUT, vec![if f == Family::Kotlin { T::Opt(Box::new(top)) } else { top }]);
        let bounded = |k: usize| c.keys.get(k).is_some_and(|key| self.bounds.borrow().get(key).is_some_and(Option::is_some));
        worst(given.iter().zip(wanted).enumerate().map(|(k, (p, q))| (k, if is_marker(p, STAR) && !is_marker(q, STAR) && !bounded(k) { &any } else { p }, q)).map(|(k, p, q)| self.contained(f, p, q, c.variance.get(k).copied().unwrap_or(""), array)))
    }

    /// Whether a value of type `a` fits a place of type `b`. `loose`: boxing too.
    fn fit(&self, f: Family, a: &T, b: &T, loose: bool) -> Fit {
        match (a, b) {
            (T::Ext(n, _), _) | (_, T::Ext(n, _)) if n == FREE => return Fit::Yes,
            (T::Ext(n, _), _) if n == SOME => return self.fit(f, &read(a.clone()), b, loose),
            (_, T::Ext(n, _)) if n == SOME => return self.fit(f, a, &read(b.clone()), loose),
            // a Kotlin call that never returns stands for any value
            (T::Cls(..), _) if f == Family::Kotlin && self.nothing(a) => return Fit::Yes,
            // a number of an unknown type
            (T::Ext(n, _), b) if n == NUMBER || n == INTEGRAL => return self.number_fit(n == INTEGRAL, b, loose),
            (T::Unknown, _) | (_, T::Unknown) => return Fit::Maybe,
            // no value: not even a type parameter takes it
            (T::Ext(n, _), b) if n == "void" && f == Family::CSharp && !is_marker(b, "void") => return Fit::No,
            (T::Var(x), T::Var(y)) if x == y => return Fit::Yes,
            (_, T::Var(k)) => {
                if matches!(a, T::Null) {
                    return if f == Family::Kotlin && !k.starts_with(LOOSE) { Fit::No } else { Fit::Yes };
                }
                // a parameter of the code around the call stands for one type nobody knows
                let Some(k) = k.strip_prefix(LOOSE) else {
                    return match a {
                        T::Opt(x) if f != Family::Kotlin => self.fit(f, x, b, loose),
                        T::Var(x) if x.starts_with(LOOSE) => Fit::Yes,
                        T::Var(x) => {
                            let bound = self.bound(x);
                            if matches!(bound, T::Var(_)) { self.fit(f, &bound, b, loose) } else { Fit::No }
                        }
                        _ => Fit::No,
                    };
                };
                let bound = self.bound(k);
                return if !bound.known() || matches!(bound, T::Var(_)) || self.bounds.borrow().get(k).is_none_or(Option::is_none) { Fit::Yes } else {
                    // a bound naming the parameter itself (`T : Comparable<T>`) is compared by its class
                    match worst(self.bounds_of(k).iter().map(|b| self.fit(f, a, &strip_args(b), true))) {
                        Fit::No => Fit::No,
                        _ => Fit::Yes,
                    }
                };
            }
            (T::Null, T::Opt(_)) => return Fit::Yes,
            (T::Null, b) => return match (f, b) {
                (Family::Kotlin, _) => Fit::No,
                (_, T::Ext(n, _)) if numeric(n).is_some() || matches!(n.as_str(), "bool" | "boolean") => Fit::No,
                (Family::CSharp, b) if self.value_type(b) => Fit::No,
                _ => Fit::Yes,
            },
            (T::Opt(a), T::Opt(b)) => return self.fit(f, a, b, loose),
            (T::Opt(a), b) => return match f {
                Family::Kotlin if self.top(b) => Fit::No,
                // a smart cast may have removed the null
                Family::Kotlin => if self.fit(f, a, b, loose) == Fit::No { Fit::No } else { Fit::Maybe },
                // `int?` is boxed, never unwrapped
                Family::CSharp if self.value_type(b) => Fit::No,
                _ => self.fit(f, a, b, loose),
            },
            (a, T::Opt(b)) => return self.fit(f, a, b, loose),
            (T::Var(k), b) => {
                if self.top(b) {
                    return Fit::Yes;
                }
                let open = k.starts_with(LOOSE);
                let bound = self.bound(k.trim_start_matches(LOOSE));
                return match () {
                    // a parameter still open may be this very type, or one below its bound
                    _ if open && (!bound.known() || matches!(bound, T::Var(_))) => Fit::Yes,
                    _ if open => match (self.fit(f, &strip_args(&bound), b, loose), self.fit(f, b, &strip_args(&bound), loose)) {
                        (Fit::No, Fit::No) => Fit::No,
                        (Fit::Yes, _) | (_, Fit::Yes) => Fit::Yes,
                        _ => Fit::Maybe,
                    },
                    _ if bound.known() => match self.fit(f, &bound, b, loose) {
                        Fit::Yes => Fit::Yes,
                        first => self.bounds_of(k).iter().skip(1).map(|x| self.fit(f, x, b, loose)).fold(first, |best, fit| match (best, fit) {
                            (Fit::Yes, _) | (_, Fit::Yes) => Fit::Yes,
                            (Fit::Maybe, _) | (_, Fit::Maybe) => Fit::Maybe,
                            _ => Fit::No,
                        }),
                    },
                    _ => Fit::No,
                };
            }
            _ => {}
        }
        // C#: a span is never an object
        if f == Family::CSharp && matches!(a, T::Cls(i, _) if self.ty(*i).lib && is_span(&self.ty(*i).name)) && !matches!(b, T::Cls(j, _) if is_span(&self.ty(*j).name)) {
            return if matches!(b, T::Ext(n, _) if numeric(n).is_none()) || matches!(b, T::Cls(j, _) if self.converts(*j)) { Fit::Maybe } else { Fit::No };
        }
        // (C# 10.5): a value whose type declares no conversion of its own is only what it extends
        if f == Family::CSharp && !self.top(b) && !matches!(b, T::Var(_) | T::Unknown) {
            let plain = match a {
                T::Ext(n, _) => n.starts_with("#anonymous"),
                T::Cls(i, _) => self.ty(*i).lib && self.ty(*i).name == "Type",
                _ => false,
            };
            match b {
                T::Ext(n, _) if plain && (n.starts_with("#anonymous") || members::extends(f, "Type", n) != Some(true)) => return if a == b { Fit::Yes } else { Fit::No },
                T::Cls(j, _) if plain && matches!(a, T::Ext(..)) && !self.converts(*j) => return Fit::No,
                T::Fun(..) if plain => return Fit::No,
                _ => {}
            }
        }
        if self.top(b) {
            return if !loose && (f == Family::Java && matches!(a, T::Ext(n, _) if boxed(n).is_some()) || f == Family::CSharp && self.value_type(a)) { Fit::No } else { Fit::Yes };
        }
        match (a, b) {
            (T::Cls(i, x), T::Cls(j, y)) => {
                let (ti, tj) = (self.ty(*i), self.ty(*j));
                let array = ti.lib && ti.name == "ArrayOf";
                if let Some(seen) = self.view(a, *j) {
                    // an array of references is an array of any supertype (Java 4.10.3, C# 17.6)
                    if array && i == j {
                        return match (x.first(), y.first()) {
                            (Some(p), Some(q)) if self.primitive(f, p) || self.primitive(f, q) => self.equal(f, p, q),
                            (Some(p), Some(q)) => self.fit(f, p, q, false),
                            _ => Fit::Maybe,
                        };
                    }
                    return self.arguments_fit(f, *j, &seen, y, array && f == Family::CSharp);
                }
                if f == Family::CSharp && (self.converts(*i) || self.converts(*j)) {
                    return Fit::Maybe;
                }
                if f == Family::CSharp {
                    // arrays and strings to spans
                    let span = matches!(tj.name.as_str(), "ReadOnlySpan" | "Span") && tj.lib;
                    if span && ti.lib && matches!(ti.name.as_str(), "ArrayOf" | "String" | "Span") {
                        let char = T::ext("char");
                        let (p, q) = (if ti.name == "String" { Some(&char) } else { x.first() }, y.first());
                        return match (p, q) {
                            _ if ti.name != "ArrayOf" && tj.name == "Span" => Fit::No,
                            (Some(p), Some(q)) => match self.equal(f, p, q) {
                                // `string[]` to `ReadOnlySpan<object>`: only the later language versions
                                Fit::No if tj.name == "ReadOnlySpan" && !self.value_type(p) && !self.value_type(q) && self.fit(f, p, q, false) != Fit::No => Fit::Yes,
                                x => x,
                            },
                            _ => Fit::Maybe,
                        };
                    }
                }
                let (_, open) = self.up(*i, x);
                if open && tj.lib && !sealed(&tj.name) && self.up(*i, x).0.iter().any(|(k, _, _)| self.supers(*k).ext.iter().any(|e| self.may_extend(f, e, &tj.name))) {
                    return Fit::Maybe;
                }
                Fit::No
            }
            (T::Cls(i, _), T::Ext(n, y)) => {
                if f == Family::Java && (numeric(n).is_some() || n == "boolean") {
                    // unboxing, then widening
                    let Some(own) = unboxed(&self.ty(*i).name).filter(|_| self.ty(*i).lib && loose) else { return Fit::No };
                    return if own == n || widens(f, own, n) { Fit::Yes } else { Fit::No };
                }
                if numeric(n).is_some() || matches!(n.as_str(), "bool" | "boolean" | "void") {
                    return if f == Family::CSharp && self.converts(*i) { Fit::Maybe } else { Fit::No };
                }
                let (levels, _) = self.up(*i, &[]);
                let simple = n.rsplit('.').next().unwrap_or(n);
                let mut unknown = false;
                for (j, _, _) in &levels {
                    for e in &self.supers(*j).ext {
                        if e.rsplit('.').next() == Some(simple) {
                            return Fit::Yes;
                        }
                        unknown |= self.may_extend(f, e, n);
                    }
                }
                let own = self.ty(*i);
                if own.name == simple {
                    // the same class, named where its declaration is not seen
                    return Fit::Maybe;
                }
                if let Some(known) = own.lib.then(|| members::extends(f, &own.name, n)).flatten().filter(|k| *k || f != Family::CSharp || calls::interface_name(n)) {
                    return match (known, y.is_empty()) {
                        (false, _) => Fit::No,
                        (true, true) => Fit::Yes,
                        (true, false) => Fit::Maybe,
                    };
                }
                let closed = own.lib && sealed(&own.name) && (f == Family::Java && !matches!(simple, "Constable" | "ConstantDesc" | "OfField") || f == Family::Kotlin && simple != "Serializable");
                if unknown || own.lib && !closed { Fit::Maybe } else { Fit::No }
            }
            (T::Ext(n, _), T::Cls(j, y)) => {
                let t = self.ty(*j);
                if !t.lib {
                    return if n.rsplit('.').next() == Some(t.name.as_str()) || f == Family::CSharp && self.converts(*j) { Fit::Maybe } else { Fit::No };
                }
                if f == Family::Java {
                    let wanted = b;
                    if let Some(b) = boxed(n) {
                        if !loose {
                            return Fit::No;
                        }
                        let T::Cls(i, _) = self.lib_type(f, b, Vec::new()) else { return Fit::Maybe };
                        return self.fit(f, &T::Cls(i, Vec::new()), wanted, false);
                    }
                }
                if numeric(n).is_some() || matches!(n.as_str(), "bool" | "void") {
                    let boxes = loose && matches!(t.name.as_str(), "IComparable" | "IFormattable" | "IEquatable");
                    return if !boxes { Fit::No } else { y.first().map_or(Fit::Yes, |q| self.equal(f, a, q)) };
                }
                // C#: a type may convert to another by an operator, but never to an interface (10.5.3)
                if let Some(known) = members::extends(f, n, &t.name).filter(|k| *k || f != Family::CSharp || calls::interface_name(&t.name)) {
                    return match (known, y.is_empty()) {
                        (false, _) => Fit::No,
                        (true, true) => Fit::Yes,
                        (true, false) => Fit::Maybe,
                    };
                }
                // final library classes have no subclass
                if sealed(&t.name) { Fit::No } else { Fit::Maybe }
            }
            (T::Ext(n, x), T::Ext(m, y)) => {
                if n == m {
                    // the declaration of the type is not here: the arguments may vary
                    let same = worst(x.iter().zip(y).map(|(p, q)| self.contained(f, p, q, "", false)));
                    let unrelated = x.iter().zip(y).any(|(p, q)| self.contained(f, p, q, OUT, false) == Fit::No && self.contained(f, p, q, IN, false) == Fit::No);
                    return if same == Fit::No && f != Family::Java && !unrelated { Fit::Maybe } else { same };
                }
                if let Some(known) = members::extends(f, n, m).filter(|k| *k || f != Family::CSharp || calls::interface_name(m)) {
                    return match (known, y.is_empty()) {
                        (false, _) => Fit::No,
                        (true, true) => Fit::Yes,
                        (true, false) => Fit::Maybe,
                    };
                }
                match (numeric(n), numeric(m)) {
                    (Some(_), Some(_)) => if widens(f, n, m) { Fit::Yes } else { Fit::No },
                    (None, None) if ![n, m].iter().any(|x| matches!(x.as_str(), "bool" | "boolean" | "void")) => Fit::Maybe,
                    _ => Fit::No,
                }
            }
            (T::Fun(r, p, x), T::Fun(s, q, y)) => {
                if p.len() + usize::from(r.is_some()) != q.len() + usize::from(s.is_some()) {
                    return Fit::No;
                }
                let (given, wanted): (Vec<&T>, Vec<&T>) = (r.as_deref().into_iter().chain(p).collect(), s.as_deref().into_iter().chain(q).collect());
                worst(given.into_iter().zip(wanted).map(|(a, b)| self.contained(f, a, b, IN, false)).chain([self.contained(f, x, y, OUT, false)]))
            }
            // a value of one delegate type is no value of another
            (T::Fun(..), T::Cls(j, _)) => if f != Family::CSharp && self.sam(*j).is_some() { Fit::Maybe } else if self.ty(*j).name == "Delegate" { Fit::Yes } else { Fit::No },
            (T::Fun(..), T::Ext(n, _)) if f == Family::CSharp && members::known(f, n) => if members::extends(f, "MulticastDelegate", n) == Some(true) { Fit::Yes } else { Fit::No },
            (T::Fun(..), T::Ext(n, _)) => if numeric(n).is_some() { Fit::No } else { Fit::Maybe },
            (T::Cls(..), T::Fun(..)) => Fit::No,
            (T::Ext(n, _), T::Fun(..)) => if numeric(n).is_some() || matches!(n.as_str(), "bool" | "boolean") { Fit::No } else { Fit::Maybe },
            (T::Tup(x, _), T::Tup(y, _)) => if x.len() == y.len() { worst(x.iter().zip(y).map(|(p, q)| self.fit(f, p, q, true))) } else { Fit::No },
            (T::Tup(..), _) | (_, T::Tup(..)) => Fit::No,
            _ => Fit::Maybe,
        }
    }

    /// (JLS 5.1.2, 5.1.7, 5.3): whether the result of an arithmetic expression with an operand of unknown
    /// type may fill a place: `int`, `long`, `float` or `double` (the first two when `integral`), boxed only as itself.
    fn number_fit(&self, integral: bool, b: &T, loose: bool) -> Fit {
        match b {
            T::Opt(b) => self.number_fit(integral, b, loose),
            T::Ext(n, _) if n == NUMBER || n == INTEGRAL => Fit::Maybe,
            T::Ext(n, _) => match numeric(n) {
                // every one of them widens to `double`
                Some(rank) if n == "double" || integral && rank > 6 => Fit::Yes,
                Some(rank) if rank >= 4 => Fit::Maybe,
                Some(_) => Fit::No,
                None => if n == "boolean" { Fit::No } else { Fit::Maybe },
            },
            T::Cls(i, _) if !self.ty(*i).lib || !loose => Fit::No,
            T::Cls(i, _) => match self.ty(*i).name.as_str() {
                "Object" | "Number" => Fit::Yes,
                "Integer" | "Long" | "Comparable" | "Serializable" => Fit::Maybe,
                "Float" | "Double" if !integral => Fit::Maybe,
                _ => Fit::No,
            },
            T::Fun(..) | T::Tup(..) => Fit::No,
            _ => Fit::Maybe,
        }
    }

    fn primitive(&self, f: Family, t: &T) -> bool {
        if f == Family::CSharp { self.value_type(t) } else { matches!(t, T::Ext(n, _) if boxed(n).is_some()) }
    }

    /// The single abstract method of an interface, its signature seen from the interface.
    fn sam(&self, i: usize) -> Option<(Rc<Sig>, Sub)> {
        let c = self.cls(i);
        if c.kind != "interface" {
            return None;
        }
        // Kotlin: a lambda is no value of an interface, unless it is a `fun interface` or a Java one
        let t = self.ty(i);
        if t.f == Family::Kotlin && t.parts[0].0 != format!("{LIB}j.kt") && !self.file(&t.parts[0].0).is_some_and(|file| {
            decl_at(file.root(), t.parts[0].1, TYPE_KINDS).is_some_and(|n| all(n).iter().take_while(|k| k.kind() != "interface").any(|k| file.t(*k) == "fun"))
        }) {
            return None;
        }
        let mut found = Vec::new();
        let args: Vec<T> = c.keys.iter().map(|k| T::Var(k.clone())).collect();
        for (j, a, _) in self.up(i, &args).0 {
            if self.cls(j).kind != "interface" {
                continue;
            }
            for &m in self.cls(j).funs.values().flatten() {
                if let Some(s) = self.sig(m).filter(|s| s.is_abstract && !s.is_static && !s.is_override) {
                    found.push((s, self.sub_of(j, &a)));
                }
            }
        }
        (found.len() == 1).then(|| found.remove(0))
    }

    /// the parameters and the result of a delegate of the repository.
    fn signature_of(&self, i: usize, args: &[T]) -> Option<(Option<T>, Vec<T>, T)> {
        if self.cls(i).kind != "delegate" {
            return None;
        }
        let (path, start) = self.ty(i).parts[0].clone();
        let file = self.file(&path)?;
        let n = decl_at(file.root(), start, &["delegate_declaration"])?;
        let sub = self.sub_of(i, args);
        let ps = field(n, "parameters").map(|p| self.params(&file, p)).unwrap_or_default().iter().map(|p| subst(&p.ty, &sub)).collect();
        Some((None, ps, field(n, "type").map_or(T::Unknown, |t| subst(&self.type_node(&file, t), &sub))))
    }

    /// The parameters and the result of a value called as a function.
    fn function(&self, t: &T) -> Option<(Option<T>, Vec<T>, T)> {
        match t {
            T::Fun(r, p, x) => Some((r.as_deref().cloned(), p.clone(), (**x).clone())),
            T::Opt(t) => self.function(t),
            T::Cls(i, args) => {
                if self.ty(*i).f == Family::CSharp {
                    return self.signature_of(*i, args);
                }
                let (s, sub) = self.sam(*i)?;
                // the function type of an interface with wildcards has their bounds (JLS 9.9)
                let args: Vec<T> = args.iter().map(|a| match a {
                    T::Ext(n, x) if n == IN => x.first().cloned().unwrap_or(T::Unknown),
                    a => read(a.clone()),
                }).collect();
                let sub2 = self.sub_of(*i, &args);
                let through = |t: &T| subst(&subst(t, &sub), &sub2);
                Some((None, s.params.iter().map(|p| through(&p.ty)).collect(), through(&s.ret)))
            }
            _ => None,
        }
    }
}

/// The library types `static_lib` declares with every member a subclass inherits.
fn complete(f: Family, name: &str) -> bool {
    if name.starts_with(crate::watcher::proto_static::FLAT) {
        return true;
    }
    let list: &[&str] = match f {
        Family::Java => &["Object", "Comparable", "CharSequence", "Serializable", "Cloneable", "Runnable", "AutoCloseable", "Closeable", "Type", "Enum", "Record", "Annotation", "Iterable",
            "Iterator", "Supplier", "Consumer", "BiConsumer", "Function", "BiFunction", "UnaryOperator", "BinaryOperator", "Predicate", "BiPredicate", "ToIntFunction", "ToLongFunction",
            "ToDoubleFunction", "IntFunction", "IntConsumer", "Callable", "Number", "Appendable", "Flushable", "Closeable", "Collection", "List", "Set", "Map", "Entry", "AbstractCollection", "AbstractList",
            "AbstractSequentialList", "AbstractSet", "AbstractMap", "SimpleEntry", "ArrayList", "HashSet", "HashMap", "LinkedHashMap", "Queue", "AbstractQueue", "ListIterator", "Throwable", "Exception",
            "Error", "RuntimeException", "AssertionError", "IllegalArgumentException", "IllegalStateException", "UnsupportedOperationException", "NullPointerException", "IndexOutOfBoundsException",
            "ClassCastException", "ArithmeticException", "SecurityException", "NoSuchElementException", "NumberFormatException", "InterruptedException", "CloneNotSupportedException", "IOException",
            "UncheckedIOException", "Thread", "InputStream", "OutputStream", "Reader", "Writer", "StringWriter", "StringReader", "ParameterizedType", "GenericArrayType", "WildcardType", "AnnotatedElement",
            "GenericDeclaration", "Member"],
        Family::CSharp => &["Object", "IDisposable", "IAsyncDisposable", "IComparable", "IEquatable", "IFormattable", "IFormatProvider", "ICustomFormatter", "IEnumerator", "IEnumerable", "Enum"],
        // the members Kotlin itself declares; those of the Java type below are in `mapped`
        _ => return !matches!(name, "ArrayList" | "HashMap" | "HashSet" | "LinkedHashMap" | "LinkedHashSet" | "TreeSet" | "TreeMap" | "Types" | "Elements" | "ThreadLocal" | "Optional" | "AtomicReference" | "Comparator" | "Throwable" | "Exception" | "Error"
            | "Path" | "File" | "InputStream" | "FileInputStream" | "Reader" | "InputStreamReader" | "BufferedReader") && mapped(name).is_none(),
    };
    list.contains(&name)
}

/// What the Java type under a Kotlin one adds to the members `static_lib` declares.
fn mapped(name: &str) -> Option<&'static [&'static str]> {
    const THROWABLE: &[&str] = &["getMessage", "getLocalizedMessage", "getCause", "initCause", "printStackTrace", "fillInStackTrace", "getStackTrace", "setStackTrace", "addSuppressed", "getSuppressed",
        "message", "cause", "stackTrace", "stackTraceToString", "suppressed", "localizedMessage", "suppressedExceptions"];
    // what the JVM collections add to the Kotlin ones
    const COLLECTION: &[&str] = &["stream", "parallelStream", "removeIf", "spliterator", "toArray", "replaceAll", "sort", "getFirst", "getLast", "addFirst", "addLast", "removeFirst",
        "removeLast", "reversed", "getOrDefault", "putIfAbsent", "computeIfAbsent", "computeIfPresent", "compute", "merge", "replace"];
    Some(match name {
        "Throwable" | "Exception" | "RuntimeException" | "Error" | "IllegalArgumentException" | "IllegalStateException" | "UnsupportedOperationException" | "IOException"
            | "NullPointerException" | "IndexOutOfBoundsException" | "NoSuchElementException" | "ClassCastException" | "NumberFormatException" | "AssertionError" | "SecurityException" | "ArithmeticException" => THROWABLE,
        "StringBuilder" => &["delete", "deleteCharAt", "deleteRange", "reverse", "replace", "capacity", "ensureCapacity", "trimToSize", "setCharAt", "appendCodePoint", "appendRange",
            "deleteAt", "insertRange", "substring", "indexOf", "lastIndexOf", "chars", "codePoints", "codePointAt", "codePointBefore", "codePointCount", "offsetByCodePoints", "getChars", "compareTo",
            "charAt", "repeat"],
        "Class" => &["getPackage", "getPackageName", "getCanonicalName", "getTypeName", "getComponentType", "getEnclosingClass", "getDeclaringClass", "getSuperclass", "getInterfaces",
            "getDeclaredClasses", "getClasses", "getDeclaredFields", "getFields", "getDeclaredField", "getField", "getDeclaredMethods", "getMethods", "getDeclaredMethod", "getMethod",
            "getDeclaredConstructor", "getConstructor", "getDeclaredConstructors", "getConstructors", "getModifiers", "isArray", "isEnum", "isInterface", "isPrimitive", "isAnnotation", "isInstance",
            "isAssignableFrom", "cast", "newInstance", "getEnumConstants", "getClassLoader", "getResource", "getResourceAsStream", "getAnnotation", "getAnnotations", "isAnnotationPresent",
            "getTypeParameters", "getGenericSuperclass", "getGenericInterfaces", "asSubclass", "componentType", "arrayType", "enclosingClass", "declaringClass", "superclass", "interfaces", "fields",
            "methods", "constructors", "modifiers", "enumConstants", "classLoader", "annotations", "typeParameters", "genericSuperclass", "genericInterfaces", "canonicalName", "typeName", "packageName"],
        "Iterable" | "Collection" | "List" | "Set" | "Map" | "MutableIterable" | "MutableCollection" | "MutableList" | "MutableSet" | "MutableMap" => COLLECTION,
        _ => return None,
    })
}

/// Library classes no other class extends.
fn sealed(name: &str) -> bool {
    matches!(name, "String" | "Class" | "KClass" | "Boolean" | "UInt" | "ULong" | "Int" | "Long" | "Short" | "Byte" | "Double" | "Float" | "Char" | "Integer" | "Character" | "ArrayOf" | "Array" | "Unit" | "Pair" | "Triple" | "Optional" | "DateTime"
        | "DateTimeOffset" | "TimeSpan" | "Guid" | "Span" | "ReadOnlySpan" | "KeyValuePair" | "ValueTask" | "StringBuilder"
        | "StringBuffer" | "Field" | "Method" | "Constructor" | "Parameter" | "Locale" | "UUID" | "Currency" | "URL" | "URI")
}

/// The open parameters of a type taken as fixed: what the parameter types of a method are when another is compared to it.
fn fixed(t: &T) -> T {
    let all = |a: &[T]| a.iter().map(fixed).collect();
    match t {
        T::Var(k) => T::Var(k.trim_start_matches(LOOSE).to_owned()),
        T::Cls(i, a) => T::Cls(*i, all(a)),
        T::Ext(n, a) => T::Ext(n.clone(), all(a)),
        T::Tup(a, n) => T::Tup(all(a), n.clone()),
        T::Fun(r, p, x) => T::Fun(r.as_ref().map(|r| Box::new(fixed(r))), all(p), Box::new(fixed(x))),
        T::Opt(t) => T::Opt(Box::new(fixed(t))),
        t => t.clone(),
    }
}

/// `expect` or `actual` before the Kotlin declaration at `start`.
fn platform_word(w: &World, path: &str, start: usize) -> Option<&'static str> {
    let file = w.file(path)?;
    let n = decl_at(file.root(), start, TYPE_KINDS)?;
    let words = kid(n, "modifiers").map(|m| file.t(m).to_owned())?;
    ["expect", "actual"].into_iter().find(|x| words.split_whitespace().any(|w| w == *x))
}

/// The module and the source set of a file (`okio/src/jvmMain/kotlin/…`).
fn source_set(path: &str) -> Option<(&str, &str)> {
    let at = path.rfind("/src/")?;
    let set = path[at + 5..].split('/').next()?;
    Some((&path[..at], set))
}

/// How far a declaration of a name declared more than once is from the file that uses it: the source set, the one it tests,
/// the common declaration, the same set of another module, the expected declaration.
fn distance(from: &str, to: &str, expect: bool) -> u8 {
    if from == to {
        return 0;
    }
    let (Some((module, set)), Some((other, target))) = (source_set(from), source_set(to)) else { return 9 };
    let main = match set.strip_suffix("Test") {
        Some(s) => format!("{s}Main"),
        None if set == "test" => "main".to_owned(),
        None => set.to_owned(),
    };
    let same = module == other;
    match () {
        _ if same && set == target => 1,
        _ if same && main == target => 2,
        _ if expect && main.starts_with("common") => 3,
        _ if main == target => 4,
        _ if expect => 5,
        _ if same => 6,
        _ => 9,
    }
}

fn is_span(name: &str) -> bool {
    matches!(name, "Span" | "ReadOnlySpan")
}

/// The least sure of several answers.
fn worst(fits: impl Iterator<Item = Fit>) -> Fit {
    let mut out = Fit::Yes;
    for x in fits {
        match x {
            Fit::No => return Fit::No,
            Fit::Maybe => out = Fit::Maybe,
            Fit::Yes => {}
        }
    }
    out
}

fn strip_args(t: &T) -> T {
    let free = |a: &[T]| vec![marker(FREE, Vec::new()); a.len()];
    match t {
        T::Cls(i, a) => T::Cls(*i, free(a)),
        T::Ext(n, a) => T::Ext(n.clone(), free(a)),
        T::Opt(t) => T::Opt(Box::new(strip_args(t))),
        t => t.clone(),
    }
}

/// A type with its parameters replaced; a projection stays one inside the arguments, and is read at the top.
fn subst(t: &T, sub: &Sub) -> T {
    read(replace(t, sub))
}

fn replace(t: &T, sub: &Sub) -> T {
    if sub.is_empty() {
        return t.clone();
    }
    match t {
        T::Var(k) => sub.iter().find(|(x, _)| x == k).map_or_else(|| t.clone(), |(_, v)| v.clone()),
        T::Cls(i, a) => T::Cls(*i, a.iter().map(|x| replace(x, sub)).collect()),
        // a projection of a projection is the inner one
        T::Ext(n, a) if n == OUT || n == IN => match a.first().map(|x| replace(x, sub)) {
            Some(T::Ext(m, b)) if [OUT, IN, STAR, FREE].contains(&m.as_str()) => if m == *n || m == FREE { T::Ext(m, b) } else { marker(STAR, Vec::new()) },
            Some(x) => T::Ext(n.clone(), vec![x]),
            None => t.clone(),
        },
        T::Ext(n, a) => T::Ext(n.clone(), a.iter().map(|x| replace(x, sub)).collect()),
        T::Tup(a, n) => T::Tup(a.iter().map(|x| subst(x, sub)).collect(), n.clone()),
        T::Fun(r, p, x) => T::Fun(r.as_ref().map(|r| Box::new(subst(r, sub))), p.iter().map(|x| subst(x, sub)).collect(), Box::new(subst(x, sub))),
        T::Opt(x) => match replace(x, sub) {
            T::Unknown => T::Unknown,
            t @ T::Opt(_) => t,
            t => T::Opt(Box::new(t)),
        },
        _ => t.clone(),
    }
}

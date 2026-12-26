// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the overload a
//! call selects by the static types of its arguments, as the compiler does (JLS 15.12.2: phase 1 without boxing,
//! phase 2 with boxing and unboxing, phase 3 variable arity; the most specific applicable method). Every relation is
//! yes / no / maybe; a maybe that could change the choice keeps the call open.

use super::generics;
use super::{declared_class, Super, Tables, Type};
use codegraph::{CodeGraph, NodeId, NodeType};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// A static type.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum St {
    Prim(&'static str),
    Null,
    Repo(NodeId),
    /// a JDK type by its qualified name
    Jdk(String),
    Array,
    /// a type variable: of the method and without a bound (any reference), or any other
    Var { free: bool },
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Tri {
    Yes,
    No,
    Maybe,
}

fn all(values: impl IntoIterator<Item = Tri>) -> Tri {
    let mut out = Tri::Yes;
    for v in values {
        match v {
            Tri::No => return Tri::No,
            Tri::Maybe => out = Tri::Maybe,
            Tri::Yes => {}
        }
    }
    out
}

fn tri(b: bool) -> Tri {
    if b {
        Tri::Yes
    } else {
        Tri::No
    }
}

const PRIMITIVES: &[&str] = &["byte", "short", "char", "int", "long", "float", "double", "boolean"];

/// A JDK type of the closed list: qualified name, final, every supertype (transitively, `Object` included).
struct Jdk {
    fqn: &'static str,
    is_final: bool,
    supers: &'static [&'static str],
}

const OBJECT: &str = "java.lang.Object";
const SERIALIZABLE: &str = "java.io.Serializable";
const COMPARABLE: &str = "java.lang.Comparable";
const CONSTABLE: &str = "java.lang.constant.Constable";
const CONSTANT_DESC: &str = "java.lang.constant.ConstantDesc";
const NUMBER: &str = "java.lang.Number";
const CHAR_SEQUENCE: &str = "java.lang.CharSequence";
const ITERABLE: &str = "java.lang.Iterable";
const COLLECTION: &str = "java.util.Collection";

const JDK: &[Jdk] = &[
    Jdk { fqn: OBJECT, is_final: false, supers: &[] },
    Jdk { fqn: "java.lang.String", is_final: true, supers: &[OBJECT, SERIALIZABLE, COMPARABLE, CHAR_SEQUENCE, CONSTABLE, CONSTANT_DESC] },
    Jdk { fqn: "java.lang.Boolean", is_final: true, supers: &[OBJECT, SERIALIZABLE, COMPARABLE, CONSTABLE] },
    Jdk { fqn: "java.lang.Character", is_final: true, supers: &[OBJECT, SERIALIZABLE, COMPARABLE, CONSTABLE] },
    Jdk { fqn: "java.lang.Byte", is_final: true, supers: &[OBJECT, NUMBER, SERIALIZABLE, COMPARABLE, CONSTABLE] },
    Jdk { fqn: "java.lang.Short", is_final: true, supers: &[OBJECT, NUMBER, SERIALIZABLE, COMPARABLE, CONSTABLE] },
    Jdk { fqn: "java.lang.Integer", is_final: true, supers: &[OBJECT, NUMBER, SERIALIZABLE, COMPARABLE, CONSTABLE, CONSTANT_DESC] },
    Jdk { fqn: "java.lang.Long", is_final: true, supers: &[OBJECT, NUMBER, SERIALIZABLE, COMPARABLE, CONSTABLE, CONSTANT_DESC] },
    Jdk { fqn: "java.lang.Float", is_final: true, supers: &[OBJECT, NUMBER, SERIALIZABLE, COMPARABLE, CONSTABLE, CONSTANT_DESC] },
    Jdk { fqn: "java.lang.Double", is_final: true, supers: &[OBJECT, NUMBER, SERIALIZABLE, COMPARABLE, CONSTABLE, CONSTANT_DESC] },
    Jdk { fqn: NUMBER, is_final: false, supers: &[OBJECT, SERIALIZABLE] },
    Jdk { fqn: CHAR_SEQUENCE, is_final: false, supers: &[OBJECT] },
    Jdk {
        fqn: "java.lang.Class",
        is_final: true,
        supers: &[
            OBJECT, SERIALIZABLE, "java.lang.reflect.GenericDeclaration", "java.lang.reflect.Type",
            "java.lang.reflect.AnnotatedElement", "java.lang.invoke.TypeDescriptor", "java.lang.invoke.TypeDescriptor.OfField", CONSTABLE,
        ],
    },
    Jdk { fqn: "java.lang.StringBuilder", is_final: true, supers: &[OBJECT, SERIALIZABLE, COMPARABLE, CHAR_SEQUENCE, "java.lang.Appendable"] },
    Jdk { fqn: COMPARABLE, is_final: false, supers: &[OBJECT] },
    Jdk { fqn: ITERABLE, is_final: false, supers: &[OBJECT] },
    Jdk { fqn: "java.lang.Runnable", is_final: false, supers: &[OBJECT] },
    Jdk { fqn: SERIALIZABLE, is_final: false, supers: &[OBJECT] },
    Jdk { fqn: "java.lang.reflect.Type", is_final: false, supers: &[OBJECT] },
    Jdk { fqn: COLLECTION, is_final: false, supers: &[OBJECT, ITERABLE] },
    Jdk { fqn: "java.util.List", is_final: false, supers: &[OBJECT, ITERABLE, COLLECTION] },
    Jdk { fqn: "java.util.Set", is_final: false, supers: &[OBJECT, ITERABLE, COLLECTION] },
    Jdk { fqn: "java.util.Map", is_final: false, supers: &[OBJECT] },
    Jdk { fqn: "java.util.AbstractMap", is_final: false, supers: &[OBJECT, "java.util.Map"] },
    Jdk { fqn: "java.lang.Cloneable", is_final: false, supers: &[OBJECT] },
    Jdk { fqn: AUTO_CLOSEABLE, is_final: false, supers: &[OBJECT] },
    Jdk { fqn: CLOSEABLE, is_final: false, supers: &[OBJECT, AUTO_CLOSEABLE] },
    Jdk { fqn: FLUSHABLE, is_final: false, supers: &[OBJECT] },
    Jdk { fqn: APPENDABLE, is_final: false, supers: &[OBJECT] },
    Jdk { fqn: READABLE, is_final: false, supers: &[OBJECT] },
    Jdk { fqn: "java.util.concurrent.Callable", is_final: false, supers: &[OBJECT] },
    Jdk { fqn: "java.lang.reflect.ParameterizedType", is_final: false, supers: &[OBJECT, "java.lang.reflect.Type"] },
    Jdk { fqn: "java.lang.reflect.GenericArrayType", is_final: false, supers: &[OBJECT, "java.lang.reflect.Type"] },
    Jdk { fqn: "java.lang.reflect.WildcardType", is_final: false, supers: &[OBJECT, "java.lang.reflect.Type"] },
    Jdk { fqn: THROWABLE, is_final: false, supers: &[OBJECT, SERIALIZABLE] },
    Jdk { fqn: EXCEPTION, is_final: false, supers: &[OBJECT, SERIALIZABLE, THROWABLE] },
    Jdk { fqn: RUNTIME_EXCEPTION, is_final: false, supers: &[OBJECT, SERIALIZABLE, THROWABLE, EXCEPTION] },
    Jdk { fqn: "java.lang.Error", is_final: false, supers: &[OBJECT, SERIALIZABLE, THROWABLE] },
    Jdk { fqn: "java.lang.IllegalArgumentException", is_final: false, supers: &[OBJECT, SERIALIZABLE, THROWABLE, EXCEPTION, RUNTIME_EXCEPTION] },
    Jdk { fqn: "java.lang.IllegalStateException", is_final: false, supers: &[OBJECT, SERIALIZABLE, THROWABLE, EXCEPTION, RUNTIME_EXCEPTION] },
    Jdk {
        fqn: "java.lang.UnsupportedOperationException",
        is_final: false,
        supers: &[OBJECT, SERIALIZABLE, THROWABLE, EXCEPTION, RUNTIME_EXCEPTION],
    },
    Jdk { fqn: "java.io.IOException", is_final: false, supers: &[OBJECT, SERIALIZABLE, THROWABLE, EXCEPTION] },
    Jdk { fqn: READER, is_final: false, supers: &[OBJECT, READABLE, CLOSEABLE, AUTO_CLOSEABLE] },
    Jdk { fqn: "java.io.StringReader", is_final: false, supers: &[OBJECT, READER, READABLE, CLOSEABLE, AUTO_CLOSEABLE] },
    Jdk { fqn: WRITER, is_final: false, supers: &[OBJECT, APPENDABLE, CLOSEABLE, FLUSHABLE, AUTO_CLOSEABLE] },
    Jdk { fqn: "java.io.StringWriter", is_final: false, supers: &[OBJECT, WRITER, APPENDABLE, CLOSEABLE, FLUSHABLE, AUTO_CLOSEABLE] },
    Jdk { fqn: "java.math.BigDecimal", is_final: false, supers: &[OBJECT, NUMBER, SERIALIZABLE, COMPARABLE] },
    Jdk { fqn: "java.math.BigInteger", is_final: false, supers: &[OBJECT, NUMBER, SERIALIZABLE, COMPARABLE] },
    Jdk { fqn: ENUM, is_final: false, supers: &[OBJECT, COMPARABLE, SERIALIZABLE, CONSTABLE] },
    Jdk { fqn: RECORD, is_final: false, supers: &[OBJECT] },
];

const AUTO_CLOSEABLE: &str = "java.lang.AutoCloseable";
const CLOSEABLE: &str = "java.io.Closeable";
const FLUSHABLE: &str = "java.io.Flushable";
const APPENDABLE: &str = "java.lang.Appendable";
const READABLE: &str = "java.lang.Readable";
const THROWABLE: &str = "java.lang.Throwable";
const EXCEPTION: &str = "java.lang.Exception";
const RUNTIME_EXCEPTION: &str = "java.lang.RuntimeException";
const READER: &str = "java.io.Reader";
const WRITER: &str = "java.io.Writer";
const ENUM: &str = "java.lang.Enum";
const RECORD: &str = "java.lang.Record";

fn jdk(fqn: &str) -> Option<&'static Jdk> {
    JDK.iter().find(|j| j.fqn == fqn)
}

fn boxed(p: &str) -> Option<&'static str> {
    Some(match p {
        "boolean" => "java.lang.Boolean",
        "char" => "java.lang.Character",
        "byte" => "java.lang.Byte",
        "short" => "java.lang.Short",
        "int" => "java.lang.Integer",
        "long" => "java.lang.Long",
        "float" => "java.lang.Float",
        "double" => "java.lang.Double",
        _ => return None,
    })
}

fn unboxed(fqn: &str) -> Option<&'static str> {
    PRIMITIVES.iter().copied().find(|p| boxed(p) == Some(fqn))
}

/// Identity or widening primitive conversion (also the primitive subtyping of JLS 4.10.1).
fn widens(from: &str, to: &str) -> bool {
    from == to
        || match from {
            "byte" => matches!(to, "short" | "int" | "long" | "float" | "double"),
            "short" | "char" => matches!(to, "int" | "long" | "float" | "double"),
            "int" => matches!(to, "long" | "float" | "double"),
            "long" => matches!(to, "float" | "double"),
            "float" => to == "double",
            _ => false,
        }
}

pub(super) struct Ctx<'g> {
    graph: &'g CodeGraph,
    t: &'g Tables,
    types: &'g HashMap<(String, i64), NodeId>,
    /// simple names of every repository type
    simple: HashSet<String>,
    /// type parameters of the types of each file
    file_parameters: HashMap<String, HashSet<String>>,
    supers: HashMap<NodeId, (HashSet<NodeId>, HashSet<String>, bool)>,
}

impl<'g> Ctx<'g> {
    pub(super) fn new(graph: &'g CodeGraph, t: &'g Tables, types: &'g HashMap<(String, i64), NodeId>) -> Self {
        let mut file_parameters: HashMap<String, HashSet<String>> = HashMap::new();
        for (id, ty) in &t.types {
            let parameters = graph.get_node(*id).ok().and_then(|n| n.properties.get_string_list_compat("java_type_parameters")).unwrap_or_default();
            file_parameters.entry(ty.path.clone()).or_default().extend(parameters);
        }
        let simple = t.types.values().map(|ty| ty.simple.clone()).collect();
        Self { graph, t, types, simple, file_parameters, supers: HashMap::new() }
    }

    /// The JDK type of the closed list a simple or qualified name denotes in the file `path`; None when a repository
    /// type has that simple name or the imports do not decide.
    fn jdk_named(&self, path: &str, name: &str) -> Option<String> {
        if name.contains('.') {
            return jdk(name).map(|j| j.fqn.to_owned());
        }
        if self.simple.contains(name) {
            return None;
        }
        let file = self.t.files.get(path);
        let suffix = format!(".{name}");
        let single: Vec<&String> = file.map(|f| f.single.iter().filter(|i| i.ends_with(&suffix)).collect()).unwrap_or_default();
        match single.as_slice() {
            // an explicitly imported JDK type, also outside the closed list (its supertypes unknown)
            [one] if one.starts_with("java.") || one.starts_with("javax.") => return Some(one.to_string()),
            [_, ..] => return None,
            [] => {}
        }
        let mut packages = vec!["java.lang".to_owned()];
        packages.extend(file.map(|f| f.star.clone()).unwrap_or_default());
        let found: Vec<&'static Jdk> = packages.iter().filter_map(|p| jdk(&format!("{p}.{name}"))).collect();
        match found.as_slice() {
            [one] => Some(one.fqn.to_owned()),
            _ => None,
        }
    }

    /// The type a parameter type written in the file `path` denotes (`method` / `bounded`: the method's type
    /// parameters, all and those with a bound).
    fn parameter(&self, path: &str, written: &str, method: &[String], bounded: &[String]) -> St {
        let cleaned: Vec<&str> = written.split_whitespace().filter(|w| !w.starts_with('@') && *w != "final").collect();
        let text = cleaned.join(" ");
        let text = text.trim();
        if text.ends_with("...") || text.ends_with(']') {
            return St::Array;
        }
        let base = text.split('<').next().unwrap_or("").trim();
        if let Some(p) = PRIMITIVES.iter().copied().find(|p| *p == base) {
            return St::Prim(p);
        }
        if method.iter().any(|m| m == base) {
            return St::Var { free: !bounded.iter().any(|b| b == base) };
        }
        if self.file_parameters.get(path).is_some_and(|p| p.contains(base)) {
            return St::Var { free: false };
        }
        self.named(path, base)
    }

    fn named(&self, path: &str, base: &str) -> St {
        let context = Type { path: path.to_owned(), simple: String::new(), supers: Vec::new(), nested: false, methods: HashSet::new() };
        match self.t.classify(&context, base) {
            Super::Repo(id) if !self.t.types[&id].nested => St::Repo(id),
            Super::Repo(_) => St::Unknown,
            Super::Jdk(fqn, _) => St::Jdk(fqn.to_owned()),
            Super::Unknown => match super::member_import(self.t, path, base) {
                Some(id) => St::Repo(id),
                None => self.jdk_named(path, base).map_or(St::Unknown, St::Jdk),
            },
        }
    }

    /// The type of an argument as the parser recorded it, in the caller's file `path`.
    pub(super) fn argument(&self, path: &str, arg: &Value) -> St {
        if let Some(p) = arg["prim"].as_str() {
            return PRIMITIVES.iter().copied().find(|x| *x == p).map_or(St::Unknown, St::Prim);
        }
        if arg["null"] == true {
            return St::Null;
        }
        if let Some(fqn) = arg["jdk"].as_str() {
            return jdk(fqn).map_or(St::Unknown, |j| St::Jdk(j.fqn.to_owned()));
        }
        let Some(ty) = arg.get("type") else { return St::Unknown };
        if let Some(expr) = ty.get("expr") {
            return match generics::eval(self.graph, self.t, self.types, path, expr, 0) {
                generics::Tv::Repo(id, _) => St::Repo(id),
                generics::Tv::Model(fqn, _) => St::Jdk(fqn.to_owned()),
                generics::Tv::Unknown => St::Unknown,
            };
        }
        if let Some(id) = declared_class(self.t, self.types, path, ty) {
            return St::Repo(id);
        }
        // a JDK type by its written name (never one a type of the file may hide)
        match ty["text"].as_str() {
            Some(text) if ty.get("typeStart").is_none() => {
                let base = text.split('<').next().unwrap_or("").trim();
                self.jdk_named(path, base).map_or(St::Unknown, St::Jdk)
            }
            _ => St::Unknown,
        }
    }

    /// Repository supertypes (transitively), JDK supertypes, whether the supertypes may be incomplete (an unknown
    /// supertype, or a JDK supertype whose own supertypes are not in the closed list).
    fn repo_supers(&mut self, id: NodeId) -> (HashSet<NodeId>, HashSet<String>, bool) {
        if let Some(found) = self.supers.get(&id) {
            return found.clone();
        }
        let mut repo: HashSet<NodeId> = HashSet::from([id]);
        let mut jdks: HashSet<String> = HashSet::from([OBJECT.to_owned()]);
        let mut unknown = false;
        let mut queue = vec![id];
        while let Some(current) = queue.pop() {
            // the implicit supertypes of an enum and a record
            let attributes = self.graph.get_node(current).ok().and_then(|n| n.properties.get_string_list_compat("attributes")).unwrap_or_default();
            let mut implicit: Vec<&str> = Vec::new();
            if attributes.iter().any(|a| a == "enum") {
                implicit.push(ENUM);
            }
            if attributes.iter().any(|a| a == "record") {
                implicit.push(RECORD);
            }
            let mut add = |fqn: &str, jdks: &mut HashSet<String>| match jdk(fqn) {
                Some(j) => {
                    jdks.insert(j.fqn.to_owned());
                    jdks.extend(j.supers.iter().map(|s| s.to_string()));
                    false
                }
                None => {
                    jdks.insert(fqn.to_owned());
                    true
                }
            };
            for fqn in implicit {
                unknown |= add(fqn, &mut jdks);
            }
            for s in self.t.supers(current) {
                match s {
                    Super::Repo(next) => {
                        if repo.insert(next) {
                            queue.push(next);
                        }
                    }
                    Super::Jdk(fqn, _) => unknown |= add(fqn, &mut jdks),
                    Super::Unknown => unknown = true,
                }
            }
        }
        let out = (repo, jdks, unknown);
        self.supers.insert(id, out.clone());
        out
    }

    /// `a <: p` for reference types.
    fn subtype(&mut self, a: &St, p: &St) -> Tri {
        match (a, p) {
            (St::Unknown, _) | (_, St::Unknown) | (St::Var { .. }, _) | (_, St::Var { .. }) => Tri::Maybe,
            (St::Prim(x), St::Prim(y)) => tri(widens(x, y)),
            (St::Prim(_), _) | (_, St::Prim(_)) => Tri::No,
            (St::Null, _) => Tri::Yes,
            (_, St::Null) => Tri::No,
            (_, St::Jdk(q)) if q == OBJECT => Tri::Yes,
            (St::Array, St::Array) => Tri::Maybe,
            (St::Array, St::Jdk(q)) => tri(q == SERIALIZABLE || q == "java.lang.Cloneable"),
            (St::Array, St::Repo(_)) => Tri::No,
            (_, St::Array) => Tri::No,
            (St::Repo(x), St::Repo(y)) => {
                let (repo, _, unknown) = self.repo_supers(*x);
                if repo.contains(y) {
                    Tri::Yes
                } else if unknown {
                    Tri::Maybe
                } else {
                    Tri::No
                }
            }
            (St::Repo(x), St::Jdk(q)) => {
                let (_, jdks, incomplete) = self.repo_supers(*x);
                if jdks.contains(q) {
                    Tri::Yes
                } else if jdk(q).is_some_and(|j| j.is_final) || !incomplete {
                    // a repository type never extends a final JDK type; all supertypes known and none is `q`
                    Tri::No
                } else {
                    Tri::Maybe
                }
            }
            // a JDK type never extends a repository type
            (St::Jdk(_), St::Repo(_)) => Tri::No,
            (St::Jdk(x), St::Jdk(q)) => {
                if x == q {
                    return Tri::Yes;
                }
                match jdk(x) {
                    Some(j) => tri(j.supers.contains(&q.as_str())),
                    None if jdk(q).is_some_and(|j| j.is_final) => Tri::No,
                    None => Tri::Maybe,
                }
            }
        }
    }

    /// Whether an argument of type `a` is compatible with a parameter of type `p` in `phase` (1 strict, 2 loose).
    fn compatible(&mut self, a: &St, p: &St, phase: u8) -> Tri {
        match (a, p) {
            (St::Unknown, _) | (_, St::Unknown) => Tri::Maybe,
            (St::Prim(_), St::Var { free }) => match (phase, free) {
                (1, _) => Tri::No,
                (_, true) => Tri::Yes,
                _ => Tri::Maybe,
            },
            (_, St::Var { free: true }) => Tri::Yes,
            (_, St::Var { free: false }) => Tri::Maybe,
            (St::Prim(x), St::Prim(y)) => tri(widens(x, y)),
            (St::Null, St::Prim(_)) => Tri::No,
            (St::Jdk(f), St::Prim(y)) => match (phase, unboxed(f)) {
                (1, _) => Tri::No,
                (_, Some(u)) => tri(widens(u, y)),
                (_, None) => Tri::No,
            },
            (_, St::Prim(_)) => Tri::No,
            (St::Prim(x), _) => match phase {
                1 => Tri::No,
                _ => match boxed(x) {
                    Some(b) => self.subtype(&St::Jdk(b.to_owned()), p),
                    None => Tri::No,
                },
            },
            _ => self.subtype(a, p),
        }
    }
}

/// A candidate signature: its declaration, its parameter types, variable arity.
pub(super) struct Candidate {
    pub id: NodeId,
    pub parameters: Vec<St>,
    pub varargs: bool,
    /// the element type of a variable arity parameter
    pub element: St,
}

impl Ctx<'_> {
    /// The candidate for a method or constructor node (parameter types resolved in its file).
    pub(super) fn candidate(&self, id: NodeId) -> Option<Candidate> {
        let node = self.graph.get_node(id).ok()?;
        if node.node_type != NodeType::Function {
            return None;
        }
        let p = &node.properties;
        let path = p.get_string("path")?.to_owned();
        let written = p.get_string_list("java_parameter_types")?.to_vec();
        let method = p.get_string_list_compat("java_method_type_parameters").unwrap_or_default();
        let bounded = p.get_string_list_compat("java_bounded_type_parameters").unwrap_or_default();
        let varargs = p.get_bool("java_varargs") == Some(true);
        let parameters: Vec<St> = written.iter().map(|w| self.parameter(&path, w, &method, &bounded)).collect();
        let element = match (varargs, written.last()) {
            (true, Some(last)) => {
                let trimmed = last.trim();
                let inner = trimmed.strip_suffix("...").or_else(|| trimmed.strip_suffix("[]")).unwrap_or(trimmed);
                if inner.ends_with(']') {
                    St::Array
                } else {
                    self.parameter(&path, inner, &method, &bounded)
                }
            }
            _ => St::Unknown,
        };
        Some(Candidate { id, parameters, varargs, element })
    }

    fn applicable(&mut self, c: &Candidate, args: &[St], phase: u8) -> Option<Tri> {
        if phase < 3 {
            if c.parameters.len() != args.len() {
                return None;
            }
            let values: Vec<Tri> = args.iter().zip(&c.parameters).map(|(a, p)| self.compatible(a, p, phase)).collect();
            return Some(all(values));
        }
        if !c.varargs || args.len() + 1 < c.parameters.len() {
            return None;
        }
        let fixed = c.parameters.len() - 1;
        let mut values = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let p = if i < fixed { &c.parameters[i] } else { &c.element };
            values.push(self.compatible(a, p, 2));
        }
        Some(all(values))
    }

    /// `m1` is more specific than `m2` (fixed arity): every parameter type a subtype of the other's.
    fn more_specific(&mut self, m1: &Candidate, m2: &Candidate) -> Tri {
        let values: Vec<Tri> = m1.parameters.iter().zip(&m2.parameters).map(|(a, b)| self.subtype(a, b)).collect();
        all(values)
    }

    /// The candidate the call selects, or None when it is not provable.
    pub(super) fn select(&mut self, candidates: &[Candidate], args: &[St]) -> Option<NodeId> {
        for phase in 1..=3u8 {
            let mut yes = Vec::new();
            let mut maybe = Vec::new();
            for (i, c) in candidates.iter().enumerate() {
                match self.applicable(c, args, phase) {
                    Some(Tri::Yes) => yes.push(i),
                    Some(Tri::Maybe) => maybe.push(i),
                    _ => {}
                }
            }
            if yes.is_empty() {
                if maybe.is_empty() {
                    continue;
                }
                return None;
            }
            if phase == 3 {
                return match (yes.as_slice(), maybe.is_empty()) {
                    ([one], true) => Some(candidates[*one].id),
                    _ => None,
                };
            }
            // the only applicable method more specific than every other possibly applicable one
            let others: Vec<usize> = yes.iter().chain(&maybe).copied().collect();
            let mut winners = Vec::new();
            for &m in &yes {
                let mut ok = true;
                for &o in &others {
                    if o != m && self.more_specific(&candidates[m], &candidates[o]) != Tri::Yes {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    winners.push(m);
                }
            }
            return match winners.as_slice() {
                [one] => Some(candidates[*one].id),
                _ => None,
            };
        }
        None
    }
}

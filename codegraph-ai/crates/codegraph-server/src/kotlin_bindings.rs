// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Kotlin calls across
//! files without the classpath. The file models (`kotlin_model` of the CodeFile nodes)
//! give packages, imports and declarations; a site left `kotlin_scope` by the parser gets
//! an edge only when no external declaration could win Kotlin's resolution (locals,
//! implicit receivers, explicit imports, package, star imports, default imports), else its
//! reason. Rules mirror
//! supertype edges and calls on the extension receiver
//! implicit receiver levels:
//! lambdas with a proven receiver, member extension bodies and calls of member extensions. Expression
//! receivers: written receivers of scope functions and `with`, stdlib collection lambdas,
//! overloads chosen by arity.
//! types of lambda parameters (`it`, explicit),
//! element of stdlib collections, collection receivers of `R.() -> Unit`
//! lambdas, members of enum constant bodies.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_kotlin::model::{Lambda, Link, Model, Receiver, Site, Super};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const CLASS_KINDS: &[&str] = &["class", "interface", "object", "companion", "enum"];

/// the members of `kotlin.String` (a final class); everything else on a string is an extension.
const STRING_MEMBERS: &[&str] = &["length", "get", "subSequence", "compareTo", "plus", "equals", "hashCode", "toString"];

fn string_h() -> Vec<String> {
    ["kotlin.String", "kotlin.CharSequence", "kotlin.Comparable", "kotlin.Any"].iter().map(|s| s.to_string()).collect()
}

fn is_kotlin_string(path: &[String]) -> bool {
    matches!(path, [s] if s == "String") || matches!(path, [k, s] if k == "kotlin" && s == "String")
}
const ANY_EXT: &[&str] = &["also", "apply", "let", "run", "takeIf", "takeUnless", "toString", "hashCode", "equals", "to"];
/// stdlib scope functions whose trailing lambda keeps the implicit receivers of the call.
/// `runCatching { … }` keeps them too (same guards: stdlib proven, no arguments, not shadowed).
const TRANSPARENT: &[&str] = &["apply", "run", "also", "let", "takeIf", "takeUnless", "runCatching"];

/// stdlib collection types (simple names; also `kotlin.collections.N`, `java.util.N`).
const STD_COLLECTIONS: &[&str] = &[
    "Iterable", "MutableIterable", "Collection", "MutableCollection", "List", "MutableList", "Set", "MutableSet", "Map", "MutableMap", "Sequence",
    "ArrayList", "HashSet", "LinkedHashSet", "HashMap", "LinkedHashMap", "ArrayDeque",
];
/// stdlib functions returning a collection or a sequence.
const STD_FACTORIES: &[&str] = &[
    "listOf", "mutableListOf", "arrayListOf", "listOfNotNull", "emptyList", "setOf", "mutableSetOf", "hashSetOf", "linkedSetOf", "emptySet",
    "mapOf", "mutableMapOf", "hashMapOf", "linkedMapOf", "emptyMap", "sequenceOf", "emptySequence",
];
/// stdlib operations of a collection/sequence returning a collection/sequence.
const STD_OPS: &[&str] = &[
    "filter", "filterNot", "filterNotNull", "filterIsInstance", "map", "mapNotNull", "mapIndexed", "flatMap", "sorted", "sortedBy",
    "sortedByDescending", "sortedWith", "reversed", "distinct", "distinctBy", "toList", "toMutableList", "toSet", "toMutableSet",
    "asSequence", "asIterable", "take", "drop", "takeWhile", "dropWhile", "withIndex", "zip", "plus", "minus",
];
/// stdlib collection functions whose trailing lambda has no receiver (no value arguments).
const STD_LAMBDA: &[&str] = &[
    "forEach", "forEachIndexed", "onEach", "map", "mapIndexed", "mapNotNull", "flatMap", "filter", "filterNot", "filterIndexed", "any", "all",
    "none", "count", "first", "firstOrNull", "last", "lastOrNull", "find", "findLast", "single", "singleOrNull", "sumOf", "maxOf", "minOf",
    "maxByOrNull", "minByOrNull", "sortedBy", "sortedByDescending", "groupBy", "associate", "associateBy", "associateWith", "partition",
    "takeWhile", "dropWhile", "distinctBy",
];

/// stdlib collection types with one type argument, the element.
const STD_ELEM_COLLECTIONS: &[&str] = &[
    "Iterable", "MutableIterable", "Collection", "MutableCollection", "List", "MutableList", "Set", "MutableSet", "Sequence", "ArrayList",
    "HashSet", "LinkedHashSet", "ArrayDeque",
];
/// stdlib operations of a collection/sequence that keep its element type.
const STD_KEEP_ELEM: &[&str] = &[
    "filter", "filterNot", "filterNotNull", "sorted", "sortedBy", "sortedByDescending", "sortedWith", "reversed", "distinct", "distinctBy",
    "toList", "toMutableList", "toSet", "toMutableSet", "asSequence", "asIterable", "take", "drop", "takeWhile", "dropWhile",
];
/// stdlib collection functions whose lambda has two parameters, the element second.
const STD_INDEXED_LAMBDA: &[&str] = &["forEachIndexed", "mapIndexed", "filterIndexed", "onEachIndexed"];
/// stdlib scope functions whose lambda parameter is the receiver.
const STD_IT_SCOPE: &[&str] = &["let", "also", "takeIf", "takeUnless"];
/// properties (members and stdlib extensions) of the stdlib collections.
const STD_COLLECTION_PROPS: &[&str] = &["size", "indices", "lastIndex", "keys", "values", "entries", "isEmpty", "javaClass", "first", "last"];

/// the type of a receiver expression. a stdlib collection with its
/// element (a repository class) when proven.
#[derive(Clone, Debug, PartialEq)]
enum ExprT {
    Repo(String),
    Std(Option<String>),
    Unknown,
}

/// `->` outside type arguments (a function type).
fn function_type(text: &str) -> bool {
    let mut depth = 0i32;
    let b = text.as_bytes();
    for i in 0..b.len() {
        match b[i] {
            b'<' => depth += 1,
            b'>' if i > 0 && b[i - 1] == b'-' => {
                if depth == 0 {
                    return true;
                }
            }
            b'>' => depth -= 1,
            _ => {}
        }
    }
    false
}

/// one implicit receiver of a site. a stdlib collection.
#[derive(Clone, Debug, PartialEq)]
enum Level {
    Class(String),
    Std,
    Unknown,
}

/// what a lambda does to the implicit receivers. `Std` a stdlib
/// collection receiver.
#[derive(Clone, Debug, PartialEq)]
enum LambdaKind {
    Receiver(String),
    Std,
    Transparent,
    Unknown,
}

type DeclRef = (usize, usize);

#[derive(Clone, Debug, PartialEq)]
enum TypeR {
    Repo(String),
    External,
    Unknown(&'static str),
}

pub(crate) enum Res {
    Edge(DeclRef, &'static str),
    Unresolved(&'static str),
}

struct ClassInfo {
    file: usize,
    idx: usize,
    kind: String,
    members: HashMap<String, Vec<DeclRef>>,
    props: HashSet<String>,
    nested: HashMap<String, String>,
    supers: Vec<Super>,
    companion: Option<String>,
    inner: bool,
    /// property declarations by name.
    prop_decls: HashMap<String, Vec<DeclRef>>,
}

/// `Foo<T>?` / `a.b.Foo` -> ["a", "b", "Foo"].
fn base_type(text: &str) -> Vec<String> {
    let mut depth = 0i32;
    let mut out = String::new();
    for ch in text.trim().chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    let out = out.trim_end_matches('?');
    let out = out.trim_matches(|c| c == '(' || c == ')');
    out.split('.').map(str::trim).filter(|p| !p.is_empty()).map(str::to_string).collect()
}

fn upper(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

pub(crate) struct Resolver {
    files: Vec<(String, Model)>,
    classes: HashMap<String, ClassInfo>,
    decl_fqn: HashMap<DeclRef, String>,
    pkg_classes: HashMap<(String, String), String>,
    pkg_funs: HashMap<(String, String), Vec<DeclRef>>,
    pkg_props: HashSet<(String, String)>,
    fq_funs: HashMap<String, Vec<DeclRef>>,
    ext_funs: HashMap<String, Vec<(usize, usize, Vec<String>)>>,
    packages: HashSet<String>,
    /// class FQNs declared more than once (source sets, expect/actual): ambiguous.
    dup_fqns: HashSet<String>,
    /// every declaration of each class.
    class_decls: HashMap<String, Vec<DeclRef>>,
    types: HashMap<(usize, Option<usize>, Vec<String>), Option<TypeR>>,
    /// every declared name of the repository and the kind of each lambda.
    names: HashSet<String>,
    lambda_kinds: HashMap<(usize, usize), LambdaKind>,
    /// names of repository extension properties.
    ext_props: HashSet<String>,
    /// types of lambda parameters (file, lambda, position), memoized.
    param_types: HashMap<(usize, usize, usize), ExprT>,
    /// every top-level declaration by (package, name).
    top: HashMap<(String, String), Vec<DeclRef>>,
}

impl Resolver {
    pub(crate) fn new(mut files: Vec<(String, Model)>) -> Resolver {
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let mut r = Resolver {
            files,
            classes: HashMap::new(),
            decl_fqn: HashMap::new(),
            pkg_classes: HashMap::new(),
            pkg_funs: HashMap::new(),
            pkg_props: HashSet::new(),
            fq_funs: HashMap::new(),
            ext_funs: HashMap::new(),
            packages: HashSet::new(),
            dup_fqns: HashSet::new(),
            class_decls: HashMap::new(),
            types: HashMap::new(),
            names: HashSet::new(),
            lambda_kinds: HashMap::new(),
            ext_props: HashSet::new(),
            param_types: HashMap::new(),
            top: HashMap::new(),
        };
        r.names = r.files.iter().flat_map(|(_, m)| m.decls.iter().map(|d| d.name.clone())).collect();
        for f in 0..r.files.len() {
            let pkg = r.files[f].1.package.join(".");
            r.packages.insert(pkg.clone());
            for i in 0..r.files[f].1.decls.len() {
                let d = r.files[f].1.decls[i].clone();
                if d.local {
                    continue;
                }
                if d.parent.is_none() {
                    r.top.entry((pkg.clone(), d.name.clone())).or_default().push((f, i));
                }
                if d.kind == "property" && d.receiver.is_some() {
                    r.ext_props.insert(d.name.clone());
                }
                let parent = d.parent;
                // a member function of an enum constant body is a member of the constant's
                // anonymous class, not of the enum class (calls in that body are `in_lambda`, never resolved)
                if d.entry.is_some() && d.kind == "function" && d.receiver.is_none() {
                    continue;
                }
                let pkind = parent.map(|p| r.files[f].1.decls[p].kind.clone());
                let pclass = pkind.as_deref().is_some_and(|k| CLASS_KINDS.contains(&k));
                if CLASS_KINDS.contains(&d.kind.as_str()) {
                    if parent.is_some() && !pclass {
                        continue;
                    }
                    let outer = parent.and_then(|p| r.decl_fqn.get(&(f, p)).cloned());
                    let fqn = match (&outer, pkg.is_empty()) {
                        (Some(o), _) => format!("{o}.{}", d.name),
                        (None, false) => format!("{pkg}.{}", d.name),
                        (None, true) => d.name.clone(),
                    };
                    r.decl_fqn.insert((f, i), fqn.clone());
                    r.class_decls.entry(fqn.clone()).or_default().push((f, i));
                    if r.classes.contains_key(&fqn) {
                        r.dup_fqns.insert(fqn.clone());
                    }
                    r.classes.insert(
                        fqn.clone(),
                        ClassInfo {
                            file: f,
                            idx: i,
                            kind: d.kind.clone(),
                            members: HashMap::new(),
                            props: HashSet::new(),
                            nested: HashMap::new(),
                            supers: d.supers.clone(),
                            companion: None,
                            inner: d.inner,
                            prop_decls: HashMap::new(),
                        },
                    );
                    match outer {
                        Some(o) => {
                            if let Some(oi) = r.classes.get_mut(&o) {
                                oi.nested.insert(d.name.clone(), fqn.clone());
                                if d.kind == "companion" {
                                    oi.companion = Some(fqn);
                                }
                            }
                        }
                        None => {
                            r.pkg_classes.insert((pkg.clone(), d.name.clone()), fqn);
                        }
                    }
                } else if d.kind == "function" {
                    if let Some(rec) = &d.receiver {
                        r.ext_funs.entry(d.name.clone()).or_default().push((f, i, base_type(rec)));
                    } else if parent.is_none() {
                        r.pkg_funs.entry((pkg.clone(), d.name.clone())).or_default().push((f, i));
                        let full = if pkg.is_empty() { d.name.clone() } else { format!("{pkg}.{}", d.name) };
                        r.fq_funs.entry(full).or_default().push((f, i));
                    } else if pclass {
                        if let Some(c) = r.decl_fqn.get(&(f, parent.unwrap())).cloned() {
                            r.classes.get_mut(&c).unwrap().members.entry(d.name.clone()).or_default().push((f, i));
                        }
                    }
                } else if d.kind == "property" {
                    if parent.is_none() && d.receiver.is_none() {
                        r.pkg_props.insert((pkg.clone(), d.name.clone()));
                    } else if pclass {
                        if let Some(c) = r.decl_fqn.get(&(f, parent.unwrap())).cloned() {
                            let info = r.classes.get_mut(&c).unwrap();
                            info.props.insert(d.name.clone());
                            info.prop_decls.entry(d.name.clone()).or_default().push((f, i));
                        }
                    }
                }
            }
        }
        r
    }

    fn model(&self, f: usize) -> &Model {
        &self.files[f].1
    }

    fn pkg(&self, f: usize) -> String {
        self.model(f).package.join(".")
    }

    fn ancestors(&self, f: usize, mut idx: Option<usize>) -> Vec<usize> {
        let mut out = Vec::new();
        while let Some(i) = idx {
            out.push(i);
            idx = self.model(f).decls[i].parent;
        }
        out
    }

    fn enclosing_classes(&self, f: usize, caller: Option<usize>) -> Vec<String> {
        self.ancestors(f, caller).into_iter().filter_map(|i| self.decl_fqn.get(&(f, i)).cloned()).collect()
    }

    fn header(&self, c: &str) -> (usize, Option<usize>) {
        let info = &self.classes[c];
        (info.file, self.model(info.file).decls[info.idx].parent)
    }

    // --- types ------------------------------------------------------------------------
    fn resolve_type(&mut self, f: usize, caller: Option<usize>, names: &[String]) -> TypeR {
        let key = (f, caller, names.to_vec());
        if let Some(r) = self.types.get(&key) {
            return r.clone().unwrap_or(TypeR::Unknown("cycle"));
        }
        self.types.insert(key.clone(), None);
        let r = self.resolve_type_uncached(f, caller, names);
        self.types.insert(key, Some(r.clone()));
        r
    }

    fn resolve_type_uncached(&mut self, f: usize, caller: Option<usize>, names: &[String]) -> TypeR {
        let pkg = self.pkg(f);
        let first = names[0].clone();
        let mut names = names.to_vec();
        let mut fqn: Option<String> = None;
        for c in self.enclosing_classes(f, caller) {
            let mut seen = HashSet::new();
            fqn = self.nested(&c, &first, &mut seen);
            if fqn.is_some() {
                break;
            }
        }
        if fqn.is_none() {
            for imp in self.model(f).imports.clone() {
                if imp.star {
                    continue;
                }
                if imp.alias.as_deref().unwrap_or(imp.path.last().unwrap()) == first {
                    let full = imp.path.join(".");
                    if self.classes.contains_key(&full) {
                        fqn = Some(full);
                        break;
                    }
                    return if self.fq_funs.contains_key(&full) { TypeR::Unknown("function") } else { TypeR::External };
                }
            }
        }
        if fqn.is_none() {
            fqn = self.pkg_classes.get(&(pkg.clone(), first.clone())).cloned();
        }
        if fqn.is_none() {
            for imp in self.model(f).imports.clone() {
                if imp.star {
                    let full = imp.path.join(".");
                    if let Some(x) = self.pkg_classes.get(&(full.clone(), first.clone())) {
                        fqn = Some(x.clone());
                        break;
                    }
                    if let Some(x) = self.classes.get(&full).and_then(|c| c.nested.get(&first)) {
                        fqn = Some(x.clone());
                        break;
                    }
                }
            }
        }
        if fqn.is_none() {
            for k in 1..names.len() {
                let prefix = names[..k].join(".");
                let full = names[..k + 1].join(".");
                if self.packages.contains(&prefix) && self.classes.contains_key(&full) {
                    fqn = Some(full);
                    names = names[k..].to_vec();
                    break;
                }
            }
        }
        let Some(mut fqn) = fqn else { return TypeR::External };
        for n in &names[1..] {
            match self.classes[&fqn].nested.get(n) {
                Some(x) => fqn = x.clone(),
                None => return TypeR::Unknown("member_path"),
            }
        }
        TypeR::Repo(fqn)
    }

    fn nested(&mut self, c: &str, name: &str, seen: &mut HashSet<String>) -> Option<String> {
        if let Some(x) = self.classes[c].nested.get(name) {
            return Some(x.clone());
        }
        let (file, parent) = self.header(c);
        for s in self.classes[c].supers.clone() {
            if seen.contains(c) {
                continue;
            }
            if let TypeR::Repo(r) = self.resolve_type(file, parent, &s.path) {
                seen.insert(c.to_string());
                if let Some(x) = self.nested(&r, name, seen) {
                    return Some(x);
                }
            }
        }
        None
    }

    /// Repository supertypes of `c`, or None if one is external or unknown.
    fn supers(&mut self, c: &str) -> Option<Vec<String>> {
        let (file, parent) = self.header(c);
        let mut out = Vec::new();
        for s in self.classes[c].supers.clone() {
            match self.resolve_type(file, parent, &s.path) {
                TypeR::Repo(r) => out.push(r),
                _ => return None,
            }
        }
        Some(out)
    }

    fn hierarchy(&mut self, c: &str) -> Option<Vec<String>> {
        let mut seen = HashSet::new();
        self.hierarchy_in(c, &mut seen)
    }

    fn hierarchy_in(&mut self, c: &str, seen: &mut HashSet<String>) -> Option<Vec<String>> {
        if !seen.insert(c.to_string()) {
            return Some(Vec::new());
        }
        let sup = self.supers(c)?;
        let mut out = vec![c.to_string()];
        for s in sup {
            out.extend(self.hierarchy_in(&s, seen)?);
        }
        Some(out)
    }

    /// `c` and its repository supertypes (external ones skipped).
    fn repo_part(&mut self, c: &str, seen: &mut HashSet<String>) -> Vec<String> {
        if !seen.insert(c.to_string()) {
            return Vec::new();
        }
        let (file, parent) = self.header(c);
        let mut out = vec![c.to_string()];
        for s in self.classes[c].supers.clone() {
            if let TypeR::Repo(r) = self.resolve_type(file, parent, &s.path) {
                out.extend(self.repo_part(&r, seen));
            }
        }
        out
    }

    fn members(&mut self, c: &str, name: &str) -> Option<Vec<DeclRef>> {
        let h = self.hierarchy(c)?;
        Some(h.iter().flat_map(|k| self.classes[k].members.get(name).cloned().unwrap_or_default()).collect())
    }

    /// A property `name` of a class: declared in its body or by its primary constructor.
    fn has_property(&self, c: &str, name: &str) -> bool {
        let info = &self.classes[c];
        info.props.contains(name) || self.model(info.file).decls[info.idx].ctor_props.iter().any(|(n, _)| n == name)
    }

    fn extension_applies(&mut self, hier: &[String], f: usize, i: usize, path: &[String]) -> bool {
        if path.is_empty() {
            return false;
        }
        let d = &self.model(f).decls[i];
        if path.len() == 1 && (d.type_params.contains(&path[0]) || path[0] == "Any" || path[0] == "T") {
            // bounds decide only on a closed hierarchy; unknown counts as applicable
            if hier.is_empty() || !d.type_params.contains(&path[0]) {
                return true;
            }
            let tp = path[0].clone();
            return self.bounds_hold(hier, f, i, &tp).unwrap_or(true);
        }
        let parent = d.parent;
        matches!(self.resolve_type(f, parent, path), TypeR::Repo(r) if hier.contains(&r))
    }

    /// does the closed hierarchy `h` satisfy every bound of the type parameter `tp` of the
    /// extension `(f, i)` (None: a bound is unknown, another type parameter or an ambiguous FQN).
    fn bounds_hold(&mut self, h: &[String], f: usize, i: usize, tp: &str) -> Option<bool> {
        let d = self.model(f).decls[i].clone();
        let mut ok = true;
        for (_, bound) in d.type_bounds.iter().filter(|(n, _)| n == tp) {
            let p = base_type(bound);
            if p.is_empty() || (p.len() == 1 && d.type_params.contains(&p[0])) {
                return None;
            }
            if p.len() == 1 && p[0] == "Any" {
                continue;
            }
            match self.resolve_type(f, d.parent, &p) {
                TypeR::Repo(r) if self.dup_fqns.contains(&r) => return None,
                TypeR::Repo(r) => ok &= h.contains(&r),
                // a closed hierarchy has no supertype outside the repository
                TypeR::External => ok = false,
                TypeR::Unknown(_) => return None,
            }
        }
        Some(ok)
    }

    // --- sites ------------------------------------------------------------------------
    pub(crate) fn file_index(&self, path: &str) -> Option<usize> {
        self.files.binary_search_by(|(p, _)| p.as_str().cmp(path)).ok()
    }

    pub(crate) fn path(&self, f: usize) -> &str {
        &self.files[f].0
    }

    pub(crate) fn resolve(&mut self, f: usize, s: &Site) -> Res {
        let found = self.resolve_by_name(f, s);
        // the only declaration of a name is not the target when it cannot take the arguments given (an
        // overload elsewhere is); the common pass, which knows the types, decides
        if let (Res::Edge((g, i), _), Some(n)) = (&found, s.given) {
            if let Some((min, max)) = self.model(*g).decls[*i].arity.filter(|_| s.kind == "call") {
                if n < min || max.is_some_and(|m| n > m) {
                    return Res::Unresolved("overload");
                }
            }
        }
        found
    }

    fn resolve_by_name(&mut self, f: usize, s: &Site) -> Res {
        if s.kind == "infix" {
            return Res::Unresolved("receiver_type");
        }
        if s.kind == "delegated" {
            return self.delegated(f, s);
        }
        match &s.receiver {
            Receiver::None => self.unqualified(f, s),
            Receiver::Path { names } => self.qualified(f, s, names),
            Receiver::This { label } if s.kind == "call" => self.this_call(f, s, label.as_deref()),
            Receiver::Super => Res::Unresolved("super"),
            Receiver::Str if s.kind == "call" => self.typed_receiver_call(f, s, &string_h(), STRING_MEMBERS),
            Receiver::Call { local: true, .. } => Res::Unresolved("receiver_type"),
            Receiver::Call { start, end, name, recv, .. } if s.kind == "call" => {
                // the receiver call as a site of the same caller and lambda context
                let mut inner = s.clone();
                (inner.start, inner.end, inner.name, inner.receiver) = (*start, *end, name.clone(), (**recv).clone());
                (inner.lambda_arity, inner.param, inner.shadowed, inner.given) = (None, None, false, None);
                let Res::Edge((fi, ii), _) = self.resolve(f, &inner) else { return Res::Unresolved("receiver_type") };
                let d = self.model(fi).decls[ii].clone();
                let ret = d.ret.as_deref().unwrap_or("").trim().to_string();
                let path = base_type(&ret);
                if ret.ends_with('?') || path.is_empty() || (path.len() == 1 && d.type_params.contains(&path[0])) {
                    return Res::Unresolved("receiver_type");
                }
                match self.resolve_type(fi, d.parent, &path) {
                    TypeR::External if is_kotlin_string(&path) => self.typed_receiver_call(f, s, &string_h(), STRING_MEMBERS),
                    // a repository type (unique FQN, closed hierarchy) declared as the return
                    // type of the receiver call: its unique member (or the one the arity selects); an open hierarchy or
                    // no member keeps the site open (no extension lookup on a call result)
                    TypeR::Repo(r) if !self.dup_fqns.contains(&r) => match self.members(&r, &s.name) {
                        None => Res::Unresolved("external_supertype"),
                        Some(ms) if ms.len() == 1 => Res::Edge(ms[0], "kotlin_call_receiver_v1"),
                        Some(ms) if !ms.is_empty() => {
                            self.by_arity(&ms, s).map_or(Res::Unresolved("overload"), |m| Res::Edge(m, "kotlin_call_receiver_v1"))
                        }
                        Some(_) => Res::Unresolved("not_member"),
                    },
                    _ => Res::Unresolved("receiver_type"),
                }
            }
            _ => Res::Unresolved("receiver_type"),
        }
    }

    /// `e.name(…)` with `e` of the known type whose closed hierarchy is `h` (members `members`): a
    /// member wins; outside lambdas and with every enclosing class closed and without a member of that name, the unique
    /// applicable top-level repository extension at the deciding scope level (explicit imports, package, star imports;
    /// the default imports come last) is the target.
    fn typed_receiver_call(&mut self, f: usize, s: &Site, h: &[String], members: &[&str]) -> Res {
        let name = s.name.as_str();
        if members.contains(&name) || s.in_lambda || s.lambda.is_some() || self.path(f).ends_with(".kts") {
            return Res::Unresolved("receiver_type");
        }
        for i in self.ancestors(f, s.caller) {
            let d = self.model(f).decls[i].clone();
            if CLASS_KINDS.contains(&d.kind.as_str()) {
                let Some(fqn) = self.decl_fqn.get(&(f, i)).cloned() else { return Res::Unresolved("receiver_type") };
                let Some(ch) = self.hierarchy(&fqn) else { return Res::Unresolved("receiver_type") };
                if ch.iter().any(|k| self.classes[k].members.contains_key(name)) {
                    return Res::Unresolved("receiver_type");
                }
            } else if d.receiver.is_some() {
                // members of an enclosing extension's receiver are in scope as implicit receivers, not on `e`: harmless
            }
        }
        match self.ext_scope_lookup(f, name, h, "kotlin_extension_receiver_v1") {
            Res::Unresolved("implicit_receiver") => Res::Unresolved("receiver_type"),
            other => other,
        }
    }

    fn ctor_edge(&self, fqn: &str) -> Res {
        let info = &self.classes[fqn];
        if matches!(info.kind.as_str(), "interface" | "object" | "companion") {
            return Res::Unresolved("not_constructor");
        }
        // with secondary constructors the arguments choose the one called (in the common pass)
        if self.model(info.file).decls.iter().any(|d| d.kind == "constructor" && d.parent == Some(info.idx)) {
            return Res::Unresolved("overload");
        }
        Res::Edge((info.file, info.idx), "kotlin_ctor_v1")
    }

    fn delegated(&mut self, f: usize, s: &Site) -> Res {
        let caller = s.caller;
        let d = caller.map(|c| self.model(f).decls[c].clone());
        if (s.name == "this" || s.name == "super") && d.as_ref().is_some_and(|d| d.kind == "constructor") {
            let d = d.unwrap();
            let Some(cls) = d.parent.and_then(|p| self.decl_fqn.get(&(f, p)).cloned()) else { return Res::Unresolved("unknown") };
            if s.name == "this" {
                return self.ctor_edge(&cls);
            }
            let (file, parent) = self.header(&cls);
            for sp in self.classes[&cls].supers.clone() {
                if let TypeR::Repo(r) = self.resolve_type(file, parent, &sp.path) {
                    if matches!(self.classes[&r].kind.as_str(), "class" | "enum") {
                        return self.ctor_edge(&r);
                    }
                }
            }
            return Res::Unresolved("external");
        }
        let cls = caller.and_then(|c| self.decl_fqn.get(&(f, c)).cloned());
        if let Some(d) = &d {
            if d.kind == "enum" && s.name == d.name {
                return match cls.as_deref() {
                    Some(c) => self.ctor_edge(c),
                    None => Res::Unresolved("unknown"),
                };
            }
        }
        let r = match &cls {
            None => self.resolve_type(f, caller, std::slice::from_ref(&s.name)),
            Some(c) => {
                let hdr = self.model(f).decls[caller.unwrap()].parent;
                let path = self.classes[c].supers.iter().find(|sp| sp.call && sp.path.last() == Some(&s.name)).map(|sp| sp.path.clone()).unwrap_or_else(|| vec![s.name.clone()]);
                self.resolve_type(f, hdr, &path)
            }
        };
        match r {
            TypeR::Repo(r) => self.ctor_edge(&r),
            TypeR::External => Res::Unresolved("external"),
            TypeR::Unknown(why) => Res::Unresolved(why),
        }
    }

    fn qualified(&mut self, f: usize, s: &Site, names: &[String]) -> Res {
        if s.shadowed {
            // a parameter of a lambda literal with a proven type
            if let (Some((li, pos)), "call") = (s.param, s.kind.as_str()) {
                return self.param_call(f, s, li, pos, names);
            }
            return Res::Unresolved("receiver_type");
        }
        let first = &names[0];
        if !upper(first) && !(1..=names.len()).any(|k| self.packages.contains(&names[..k].join("."))) {
            return Res::Unresolved("receiver_type");
        }
        if self.is_value(f, s.caller, first) {
            return Res::Unresolved("receiver_type");
        }
        let fqn = match self.resolve_type(f, s.caller, names) {
            TypeR::External => return Res::Unresolved("external"),
            TypeR::Unknown(why) => return Res::Unresolved(if why == "member_path" { "receiver_type" } else { why }),
            TypeR::Repo(r) => r,
        };
        let kind = self.classes[&fqn].kind.clone();
        let target = if matches!(kind.as_str(), "object" | "companion") {
            fqn.clone()
        } else {
            if s.kind == "call" {
                if let Some(n) = self.classes[&fqn].nested.get(&s.name).cloned() {
                    return self.ctor_edge(&n);
                }
            }
            match self.classes[&fqn].companion.clone() {
                Some(c) => c,
                None => return Res::Unresolved("not_member"),
            }
        };
        if s.kind == "call" {
            if let Some(n) = self.classes[&target].nested.get(&s.name).cloned() {
                return self.ctor_edge(&n);
            }
        }
        match self.members(&target, &s.name) {
            None => Res::Unresolved("external_supertype"),
            Some(ms) if ms.len() == 1 => Res::Edge(ms[0], "kotlin_object_member_v1"),
            Some(ms) if ms.is_empty() => Res::Unresolved("not_member"),
            Some(ms) => self.by_arity(&ms, s).map_or(Res::Unresolved("overload"), |d| Res::Edge(d, "kotlin_object_member_v1")),
        }
    }

    /// A repository property or variable named `name` in scope (A-KT-1 covers the
    /// properties of external supertypes).
    fn is_value(&mut self, f: usize, caller: Option<usize>, name: &str) -> bool {
        for c in self.enclosing_classes(f, caller) {
            let h = self.hierarchy(&c).unwrap_or_else(|| vec![c.clone()]);
            if h.iter().any(|k| self.classes[k].props.contains(name)) {
                return true;
            }
        }
        self.pkg_props.contains(&(self.pkg(f), name.to_string()))
    }

    /// `p.a.b.f(…)` with `p` the parameter `pos` of the lambda `li`: the member `f` of the proven type.
    fn param_call(&mut self, f: usize, s: &Site, li: usize, pos: usize, names: &[String]) -> Res {
        let mut t = self.param_type(f, li, pos);
        for name in &names[1..] {
            t = match t {
                ExprT::Repo(c) => self.link_type(&c, &Link { name: name.clone(), call: false, local: false, ty: None, this: false, param: None }),
                _ => ExprT::Unknown,
            };
        }
        let ExprT::Repo(c) = t else { return Res::Unresolved("receiver_type") };
        match self.members(&c, &s.name) {
            None => Res::Unresolved("external_supertype"),
            Some(ms) if ms.len() == 1 => Res::Edge(ms[0], "kotlin_lambda_param_v1"),
            Some(ms) if ms.is_empty() => Res::Unresolved("receiver_type"),
            Some(ms) => self.by_arity(&ms, s).map_or(Res::Unresolved("overload"), |d| Res::Edge(d, "kotlin_lambda_param_v1")),
        }
    }

    /// the type of the parameter `pos` of the lambda literal `li` of file `f` (memoized).
    fn param_type(&mut self, f: usize, li: usize, pos: usize) -> ExprT {
        if let Some(t) = self.param_types.get(&(f, li, pos)) {
            return t.clone();
        }
        self.param_types.insert((f, li, pos), ExprT::Unknown);
        let t = self.param_type_uncached(f, li, pos);
        self.param_types.insert((f, li, pos), t.clone());
        t
    }

    fn param_type_uncached(&mut self, f: usize, li: usize, pos: usize) -> ExprT {
        let Some(l) = self.model(f).lambdas.get(li).cloned() else { return ExprT::Unknown };
        let Some(s) = l.call.clone().filter(|_| !l.object) else { return ExprT::Unknown };
        let count = l.params.as_ref().map_or(1, Vec::len);
        if let Some(p) = l.params.as_ref().and_then(|ps| ps.get(pos)) {
            if p.destructured {
                return ExprT::Unknown;
            }
            // 1. a written type
            if let Some(ty) = &p.ty {
                let tparams = self.type_params_around(f, s.caller);
                return self.written_type(f, s.caller, ty, &tparams);
            }
        }
        // 2. the lambda of `e.n { … }` with `n` a proven stdlib function
        let Some(chain) = l.recv.clone() else { return ExprT::Unknown };
        let name = s.name.as_str();
        if s.receiver == Receiver::None || !self.std_fun_proven(f, name) {
            return ExprT::Unknown;
        }
        let element = (STD_LAMBDA.contains(&name) && !STD_INDEXED_LAMBDA.contains(&name) && !l.args && pos == 0 && count == 1)
            || (name == "joinToString" && s.lambda_arity.is_some() && pos == 0 && count == 1)
            || (STD_INDEXED_LAMBDA.contains(&name) && !l.args && pos == 1 && count == 2);
        if element {
            return match self.chain_type(f, &s, &chain) {
                ExprT::Std(Some(c)) => ExprT::Repo(c),
                _ => ExprT::Unknown,
            };
        }
        if STD_IT_SCOPE.contains(&name) && !l.args && pos == 0 && count == 1 {
            if let ExprT::Repo(c) = self.chain_type(f, &s, &chain) {
                let Some(h) = self.hierarchy(&c) else { return ExprT::Unknown };
                if h.iter().any(|k| self.classes[k].members.contains_key(name) || self.classes[k].props.contains(name)) {
                    return ExprT::Unknown;
                }
                return ExprT::Repo(c);
            }
        }
        ExprT::Unknown
    }

    fn this_call(&mut self, f: usize, s: &Site, label: Option<&str>) -> Res {
        let mut classes = self.enclosing_classes(f, s.caller);
        // `this` of the innermost lambda with a proven receiver
        if label.is_none() {
            let mut li = s.lambda;
            while let Some(i) = li {
                match self.lambda_kind(f, i) {
                    LambdaKind::Receiver(r) => return self.member_of(&r, s).unwrap_or(Res::Unresolved("not_member")),
                    LambdaKind::Unknown | LambdaKind::Std => return Res::Unresolved("implicit_receiver"),
                    LambdaKind::Transparent => li = self.model(f).lambdas[i].parent,
                }
            }
        }
        if s.in_lambda && label.is_none() && s.lambda.is_none() {
            return Res::Unresolved("implicit_receiver");
        }
        if let Some(l) = label {
            classes.retain(|c| c.rsplit('.').next() == Some(l));
        }
        if classes.is_empty() {
            return Res::Unresolved("implicit_receiver");
        }
        if label.is_none() && self.enclosing_extension(f, s.caller) {
            return Res::Unresolved("implicit_receiver");
        }
        self.member_of(&classes[0].clone(), s).unwrap_or(Res::Unresolved("not_member"))
    }

    fn member_of(&mut self, c: &str, s: &Site) -> Option<Res> {
        match self.members(c, &s.name) {
            None => Some(Res::Unresolved("implicit_receiver")),
            Some(ms) if ms.len() == 1 => Some(Res::Edge(ms[0], "kotlin_member_v1")),
            Some(ms) if !ms.is_empty() => Some(self.by_arity(&ms, s).map_or(Res::Unresolved("overload"), |d| Res::Edge(d, "kotlin_member_v1"))),
            Some(_) => None,
        }
    }

    fn enclosing_extension(&self, f: usize, caller: Option<usize>) -> bool {
        for i in self.ancestors(f, caller) {
            let d = &self.model(f).decls[i];
            if CLASS_KINDS.contains(&d.kind.as_str()) {
                return false;
            }
            if d.receiver.is_some() {
                return true;
            }
        }
        false
    }

    /// Implicit receivers from the innermost, or None if one is unknown.
    fn receivers(&mut self, f: usize, caller: Option<usize>) -> Option<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        let mut boundary = false;
        for i in self.ancestors(f, caller) {
            let d = self.model(f).decls[i].clone();
            if !CLASS_KINDS.contains(&d.kind.as_str()) {
                if d.receiver.is_some() {
                    return None;
                }
                continue;
            }
            let c = self.decl_fqn.get(&(f, i)).cloned()?;
            let (kind, companion, inner) = {
                let info = &self.classes[&c];
                (info.kind.clone(), info.companion.clone(), info.inner)
            };
            if !boundary || matches!(kind.as_str(), "object" | "companion") {
                out.push(c.clone());
            }
            if let Some(comp) = companion {
                out.push(comp);
            }
            for sc in self.hierarchy(&c).unwrap_or_default() {
                if let Some(comp) = self.classes[&sc].companion.clone() {
                    if !out.contains(&comp) {
                        out.push(comp);
                    }
                }
            }
            if !inner {
                boundary = true;
            }
        }
        Some(out)
    }

    /// (subtype, supertype, supertype is an interface) for every supertype of a
    /// non-local class declaration that resolves to exactly one repository class or interface (header scope, as
    /// for nested-class lookups); external, unknown and ambiguous (duplicate FQN) supertypes give nothing.
    pub(crate) fn supertype_edges(&mut self) -> Vec<(DeclRef, DeclRef, bool)> {
        let mut decls: Vec<DeclRef> = self.decl_fqn.keys().copied().collect();
        decls.sort();
        let mut out = Vec::new();
        for (f, i) in decls {
            let d = self.model(f).decls[i].clone();
            for sp in &d.supers {
                let TypeR::Repo(r) = self.resolve_type(f, d.parent, &sp.path) else { continue };
                if self.dup_fqns.contains(&r) {
                    continue;
                }
                let info = &self.classes[&r];
                let interface = match info.kind.as_str() {
                    "interface" => true,
                    "class" => false,
                    _ => continue,
                };
                let target = (info.file, info.idx);
                if target != (f, i) && !out.iter().any(|(a, b, _)| *a == (f, i) && *b == target) {
                    out.push(((f, i), target, interface));
                }
            }
        }
        out
    }

    /// does the extension `(fi, ii)` with receiver `path` apply to the closed hierarchy `h`
    /// (None: its receiver is not known).
    fn ext_applies(&mut self, h: &[String], fi: usize, ii: usize, path: &[String]) -> Option<bool> {
        if path.is_empty() {
            return None;
        }
        let d = &self.model(fi).decls[ii];
        if path.len() == 1 && d.type_params.contains(&path[0]) {
            let tp = path[0].clone();
            return self.bounds_hold(h, fi, ii, &tp);
        }
        if path.len() == 1 && (path[0] == "Any" || path[0] == "T") {
            return Some(true);
        }
        let parent = d.parent;
        match self.resolve_type(fi, parent, path) {
            TypeR::Repo(r) => Some(h.contains(&r)),
            // kotlin.String / CharSequence / Comparable receivers
            TypeR::External => match path.last().map(String::as_str) {
                Some(last @ ("String" | "CharSequence" | "Comparable")) if path.len() == 1 || path[0] == "kotlin" => {
                    Some(h.contains(&format!("kotlin.{last}")))
                }
                _ => Some(false),
            },
            TypeR::Unknown(_) => None,
        }
    }

    /// the unique applicable candidate (Ok(Some)), none applicable (Ok(None)) or undecidable
    /// (Err with the reason). several applicable ⇒ the most specific one, if any.
    fn decide_ext(&mut self, h: &[String], cands: &[(usize, usize, Vec<String>)]) -> Result<Option<DeclRef>, &'static str> {
        let mut app = Vec::new();
        for (fi, ii, path) in cands {
            match self.ext_applies(h, *fi, *ii, path) {
                None => return Err("implicit_receiver"),
                Some(true) => app.push((*fi, *ii)),
                Some(false) => {}
            }
        }
        match app.len() {
            0 => Ok(None),
            1 => Ok(Some(app[0])),
            _ => self.most_specific(&app).map(Some).ok_or("ambiguous_extension"),
        }
    }

    /// among applicable top-level extensions with the same value parameters, the one whose
    /// receiver (a repository class, same nullability) is a strict subtype of every other receiver (`Any` is a
    /// supertype of all); a type-parameter receiver, different parameters or no strict winner give None.
    fn most_specific(&mut self, app: &[DeclRef]) -> Option<DeclRef> {
        enum Recv {
            Any,
            Class(String),
        }
        let mut recvs = Vec::new();
        let first = &self.model(app[0].0).decls[app[0].1];
        let (params, nullable) = (first.ext_params.clone()?, first.receiver.as_deref()?.trim().ends_with('?'));
        for &(fi, ii) in app {
            let d = self.model(fi).decls[ii].clone();
            let rec = d.receiver.as_deref()?.trim().to_string();
            if d.ext_params.as_deref() != Some(params.as_str()) || rec.ends_with('?') != nullable {
                return None;
            }
            let path = base_type(&rec);
            if path.is_empty() || (path.len() == 1 && d.type_params.contains(&path[0])) {
                return None;
            }
            if path.len() == 1 && path[0] == "Any" {
                recvs.push(Recv::Any);
                continue;
            }
            match self.resolve_type(fi, d.parent, &path) {
                TypeR::Repo(r) if !self.dup_fqns.contains(&r) => recvs.push(Recv::Class(r)),
                _ => return None,
            }
        }
        let mut winner = None;
        for (e, re) in recvs.iter().enumerate() {
            let Recv::Class(re) = re else { continue };
            let mut seen = HashSet::new();
            let supers = self.repo_part(re, &mut seen);
            let beats_all = recvs.iter().enumerate().all(|(x, rx)| {
                x == e
                    || match rx {
                        Recv::Any => true,
                        Recv::Class(rx) => rx != re && supers.contains(rx),
                    }
            });
            if beats_all {
                if winner.is_some() {
                    return None;
                }
                winner = Some(app[e]);
            }
        }
        winner
    }

    /// (mirrors `extension_receiver_call` of resolve_rules.py): in the body of `fun T.x()` (the
    /// only extension around the site, no class around it, not a script) a call without receiver of a lowercase name
    /// resolves to the unique applicable repository extension in scope when `T` is a repository class with a closed
    /// hierarchy without a member, property or nested class of that name and nothing else of that name is in scope
    /// at the deciding level (explicit imports, package, star imports); otherwise `implicit_receiver`.
    fn extension_receiver_call(&mut self, f: usize, s: &Site) -> Res {
        let no = Res::Unresolved("implicit_receiver");
        let name = s.name.as_str();
        if self.path(f).ends_with(".kts") || ANY_EXT.contains(&name) {
            return no;
        }
        let mut ext = None;
        let mut tparams: HashSet<String> = HashSet::new();
        for i in self.ancestors(f, s.caller) {
            let d = &self.model(f).decls[i];
            if CLASS_KINDS.contains(&d.kind.as_str()) {
                return no;
            }
            tparams.extend(d.type_params.iter().cloned());
            if d.receiver.is_some() {
                if ext.is_some() {
                    return no;
                }
                ext = Some(i);
            }
        }
        let Some(ext) = ext else { return no };
        let d = self.model(f).decls[ext].clone();
        let rec = d.receiver.as_deref().unwrap_or("").trim().to_string();
        let path = base_type(&rec);
        if rec.ends_with('?') || path.is_empty() || tparams.contains(&path[0]) {
            return no;
        }
        let h = match self.resolve_type(f, d.parent, &path) {
            TypeR::Repo(t) => {
                let Some(h) = self.hierarchy(&t) else { return no };
                if h.iter().any(|k| {
                    let c = &self.classes[k];
                    c.members.contains_key(name) || c.props.contains(name) || c.nested.contains_key(name)
                }) {
                    return no;
                }
                h
            }
            // `fun String.x()` (kotlin.String: final, closed member list)
            TypeR::External if is_kotlin_string(&path) && !STRING_MEMBERS.contains(&name) => string_h(),
            _ => return no,
        };
        self.ext_scope_lookup(f, name, &h, "kotlin_extension_receiver_v1")
    }

    /// The top-level repository extension `name` applicable to the hierarchy `h` at the deciding scope level of `f`.
    fn ext_scope_lookup(&mut self, f: usize, name: &str, h: &[String], resolver: &'static str) -> Res {
        let no = Res::Unresolved("implicit_receiver");
        let h = h.to_vec();
        // a `private` top-level extension is visible in its own file only
        let top_ext: Vec<(usize, usize, Vec<String>)> = self
            .ext_funs
            .get(name)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|(fi, ii, _)| self.model(*fi).decls[*ii].parent.is_none() && (*fi == f || !self.model(*fi).decls[*ii].private))
            .collect();
        let pkg = self.pkg(f);
        let edge = |r: DeclRef| Res::Edge(r, resolver);
        let explicit: Vec<_> = self.model(f).imports.iter().filter(|imp| !imp.star && imp.alias.as_deref().unwrap_or(imp.path.last().unwrap()) == name).cloned().collect();
        if !explicit.is_empty() {
            let mut cands = Vec::new();
            for imp in explicit {
                let full = imp.path.join(".");
                let owner = imp.path[..imp.path.len() - 1].join(".");
                let last = imp.path.last().unwrap().clone();
                if self.classes.contains_key(&full) || self.fq_funs.contains_key(&full) || self.classes.contains_key(&owner) {
                    return no;
                }
                if owner != pkg
                    && (self.pkg_funs.contains_key(&(pkg.clone(), name.to_string()))
                        || self.pkg_classes.contains_key(&(pkg.clone(), name.to_string()))
                        || top_ext.iter().any(|(fi, _, _)| self.pkg(*fi) == pkg))
                {
                    return no;
                }
                let c: Vec<_> = top_ext.iter().filter(|(fi, ii, _)| self.pkg(*fi) == owner && self.model(*fi).decls[*ii].name == last).cloned().collect();
                if c.is_empty() {
                    return no;
                }
                cands.extend(c);
            }
            return match self.decide_ext(&h, &cands) {
                Ok(Some(r)) => edge(r),
                Ok(None) => no,
                Err(why) => Res::Unresolved(why),
            };
        }
        if self.pkg_funs.contains_key(&(pkg.clone(), name.to_string())) || self.pkg_classes.contains_key(&(pkg.clone(), name.to_string())) {
            return no;
        }
        let same: Vec<_> = top_ext.iter().filter(|(fi, _, _)| self.pkg(*fi) == pkg).cloned().collect();
        match self.decide_ext(&h, &same) {
            Err(why) => return Res::Unresolved(why),
            Ok(Some(r)) => return edge(r),
            Ok(None) => {}
        }
        let mut stars = Vec::new();
        for imp in self.model(f).imports.clone() {
            if !imp.star {
                continue;
            }
            let full = imp.path.join(".");
            if self.packages.contains(&full) {
                if self.pkg_funs.contains_key(&(full.clone(), name.to_string())) || self.pkg_classes.contains_key(&(full.clone(), name.to_string())) {
                    return no;
                }
                stars.push(full);
            } else if let Some(c) = self.classes.get(&full) {
                if c.nested.contains_key(name) || c.members.contains_key(name) {
                    return no;
                }
            } else {
                return no;
            }
        }
        let starred: Vec<_> = top_ext.iter().filter(|(fi, _, _)| {
            let p = self.pkg(*fi);
            p != pkg && stars.contains(&p)
        }).cloned().collect();
        match self.decide_ext(&h, &starred) {
            Ok(Some(r)) => edge(r),
            Ok(None) => no,
            Err(why) => Res::Unresolved(why),
        }
    }

    // --- expression receivers --------------------------------------------------------------
    /// The only function among `ms` whose arity accepts the call with a trailing lambda `s`, if its last parameter has
    /// a function type.
    fn by_arity(&self, ms: &[DeclRef], s: &Site) -> Option<DeclRef> {
        let n = s.lambda_arity?;
        let fit: Vec<DeclRef> = ms
            .iter()
            .copied()
            .filter(|&(f, i)| match self.model(f).decls[i].arity {
                Some((min, max)) => min <= n && max.is_none_or(|m| n <= m),
                None => true,
            })
            .collect();
        match fit.as_slice() {
            [d] if self.model(d.0).decls[d.1].kind == "function" && self.model(d.0).decls[d.1].last_fn_param.is_some() => Some(*d),
            _ => None,
        }
    }

    /// Type parameters of a declaration and of the declarations around it.
    fn type_params_around(&self, f: usize, idx: Option<usize>) -> HashSet<String> {
        self.ancestors(f, idx).into_iter().flat_map(|i| self.model(f).decls[i].type_params.clone()).collect()
    }

    /// Imports of `f` do not hide a stdlib function `name` (no explicit import of the name, every star import known).
    fn std_imports_ok(&self, f: usize, name: &str) -> bool {
        self.model(f).imports.iter().all(|imp| {
            let full = imp.path.join(".");
            if !imp.star {
                return imp.alias.as_deref().unwrap_or(imp.path.last().map(String::as_str).unwrap_or("")) != name;
            }
            self.packages.contains(&full)
                || self.classes.contains_key(&full)
                || full.starts_with("java.")
                || full.starts_with("javax.")
                || full == "kotlin"
                || full.starts_with("kotlin.")
        })
    }

    /// A stdlib function called with a written receiver: no repository declaration of that name, imports clean.
    fn std_fun_proven(&self, f: usize, name: &str) -> bool {
        !self.names.contains(name) && self.std_imports_ok(f, name)
    }

    /// The simple type name `n` written in file `f` is the stdlib collection type.
    fn std_type_proven(&self, f: usize, n: &str) -> bool {
        if !STD_COLLECTIONS.contains(&n) || self.names.contains(n) {
            return false;
        }
        self.model(f).imports.iter().all(|imp| {
            let full = imp.path.join(".");
            if !imp.star {
                return imp.alias.as_deref().unwrap_or(imp.path.last().map(String::as_str).unwrap_or("")) != n
                    || full == format!("kotlin.collections.{n}")
                    || full == format!("java.util.{n}");
            }
            self.packages.contains(&full) || self.classes.contains_key(&full) || full == "kotlin" || full.starts_with("kotlin.") || full == "java.util"
        })
    }

    /// The type written as `text` in file `f`, scope `scope`, with the type parameters `tparams` in scope.
    fn written_type(&mut self, f: usize, scope: Option<usize>, text: &str, tparams: &HashSet<String>) -> ExprT {
        if function_type(text) {
            return ExprT::Unknown;
        }
        let path = base_type(text);
        if path.is_empty() || tparams.contains(&path[0]) {
            return ExprT::Unknown;
        }
        match self.resolve_type(f, scope, &path) {
            TypeR::Repo(r) if !self.dup_fqns.contains(&r) => return ExprT::Repo(r),
            TypeR::Repo(_) | TypeR::Unknown(_) => return ExprT::Unknown,
            TypeR::External => {}
        }
        let last = path.last().unwrap().as_str();
        let std = match path.len() {
            1 => self.std_type_proven(f, last),
            _ => {
                let owner = path[..path.len() - 1].join(".");
                (owner == "kotlin.collections" || owner == "java.util") && STD_COLLECTIONS.contains(&last)
            }
        };
        if std {
            ExprT::Std(self.std_element(f, scope, text, last, tparams))
        } else {
            ExprT::Unknown
        }
    }

    /// the element of the stdlib collection type `text` (simple name `last`): its only type
    /// argument when it is a repository class (not a type parameter, not nullable, `out` allowed).
    fn std_element(&mut self, f: usize, scope: Option<usize>, text: &str, last: &str, tparams: &HashSet<String>) -> Option<String> {
        if !STD_ELEM_COLLECTIONS.contains(&last) {
            return None;
        }
        let text = text.trim();
        let open = text.find('<')?;
        let close = text.rfind('>')?;
        let args = &text[open + 1..close];
        let mut depth = 0i32;
        for ch in args.chars() {
            match ch {
                '<' | '(' => depth += 1,
                '>' | ')' => depth -= 1,
                ',' if depth == 0 => return None,
                _ => {}
            }
        }
        let arg = args.trim();
        let arg = arg.strip_prefix("out ").map(str::trim).unwrap_or(arg);
        if arg.is_empty() || arg == "*" || arg.starts_with("in ") || arg.ends_with('?') || function_type(arg) {
            return None;
        }
        let path = base_type(arg);
        if path.is_empty() || tparams.contains(&path[0]) {
            return None;
        }
        match self.resolve_type(f, scope, &path) {
            TypeR::Repo(r) if !self.dup_fqns.contains(&r) => Some(r),
            _ => None,
        }
    }

    /// The declared type of the declaration `(f, i)` (a function's return type or a property's type).
    fn decl_type(&mut self, f: usize, i: usize) -> ExprT {
        let d = self.model(f).decls[i].clone();
        let Some(ret) = d.ret else { return ExprT::Unknown };
        let tparams = self.type_params_around(f, Some(i));
        self.written_type(f, d.parent, &ret, &tparams)
    }

    /// An object/companion named by a type path, or the companion of a class (as a value).
    fn value_of_class(&self, fqn: &str) -> ExprT {
        let info = &self.classes[fqn];
        match info.kind.as_str() {
            "object" | "companion" if !self.dup_fqns.contains(fqn) => ExprT::Repo(fqn.to_string()),
            "object" | "companion" => ExprT::Unknown,
            _ => info.companion.clone().map_or(ExprT::Unknown, ExprT::Repo),
        }
    }

    /// The only property `name` of the closed hierarchy of `c` (members and `val`/`var` constructor parameters): Ok(None)
    /// when there is none, Err when it is unknown (open hierarchy, several, or `strict` and a member function or a
    /// nested class of that name).
    fn class_prop(&mut self, c: &str, name: &str, strict: bool) -> Result<Option<ExprT>, ()> {
        let h = self.hierarchy(c).ok_or(())?;
        let mut found: Vec<(usize, usize, Option<String>)> = Vec::new();
        for k in &h {
            let info = &self.classes[k];
            if strict && (info.members.contains_key(name) || info.nested.contains_key(name)) {
                return Err(());
            }
            for &(f, i) in info.prop_decls.get(name).into_iter().flatten() {
                found.push((f, i, None));
            }
            let d = &self.model(info.file).decls[info.idx];
            for (n, ty) in &d.ctor_props {
                if n == name {
                    found.push((info.file, info.idx, Some(ty.clone())));
                }
            }
        }
        match found.as_slice() {
            [] => Ok(None),
            [(f, i, None)] => Ok(Some(self.decl_type(*f, *i))),
            [(f, i, Some(ty))] => {
                let (f, i, ty) = (*f, *i, ty.clone());
                let tparams = self.type_params_around(f, Some(i));
                Ok(Some(self.written_type(f, Some(i), &ty, &tparams)))
            }
            _ => Err(()),
        }
    }

    /// The type of a non-local lowercase name at the site `s`: a property of the receiver levels, then of the package.
    fn name_type(&mut self, f: usize, s: &Site, name: &str) -> ExprT {
        let Some(levels) = self.levels(f, s) else { return ExprT::Unknown };
        for level in levels {
            let c = match level {
                Level::Class(c) => c,
                // a stdlib collection receiver hides only its properties
                Level::Std if !STD_COLLECTION_PROPS.contains(&name) && !self.ext_props.contains(name) && self.std_imports_ok(f, name) => continue,
                _ => return ExprT::Unknown,
            };
            match self.class_prop(&c, name, true) {
                Err(()) => return ExprT::Unknown,
                Ok(Some(t)) => return t,
                Ok(None) => {}
            }
        }
        if self.model(f).imports.iter().any(|imp| !imp.star && imp.alias.as_deref().unwrap_or(imp.path.last().map(String::as_str).unwrap_or("")) == name) {
            return ExprT::Unknown;
        }
        let pkg = self.pkg(f);
        let mut top = Vec::new();
        for g in 0..self.files.len() {
            if self.pkg(g) != pkg {
                continue;
            }
            for (i, d) in self.model(g).decls.iter().enumerate() {
                if d.parent.is_none() && !d.local && d.kind == "property" && d.receiver.is_none() && d.name == name {
                    top.push((g, i));
                }
            }
        }
        match top.as_slice() {
            [(g, i)] => self.decl_type(*g, *i),
            _ => ExprT::Unknown,
        }
    }

    /// The type of the receiver chain of the trailing lambda of the call `s`.
    fn chain_type(&mut self, f: usize, s: &Site, chain: &[Link]) -> ExprT {
        let Some(head) = chain.first() else { return ExprT::Unknown };
        let mut rest = 1;
        let mut t = if head.this {
            match self.levels(f, s).and_then(|l| l.into_iter().next()) {
                Some(Level::Class(c)) => ExprT::Repo(c),
                _ => ExprT::Unknown,
            }
        } else if head.local {
            match (&head.ty, head.call, head.param) {
                (Some(ty), false, _) => {
                    let tparams = self.type_params_around(f, s.caller);
                    let ty = ty.clone();
                    self.written_type(f, s.caller, &ty, &tparams)
                }
                // a parameter of a lambda literal
                (None, false, Some((li, pos))) => self.param_type(f, li, pos),
                _ => ExprT::Unknown,
            }
        } else if !head.call && upper(&head.name) {
            // a type path `A.B` / `A.B(…)` (uppercase links, a call only last)
            let mut path = vec![head.name.clone()];
            let mut call = false;
            while rest < chain.len() && upper(&chain[rest].name) && !call {
                path.push(chain[rest].name.clone());
                call = chain[rest].call;
                rest += 1;
            }
            if self.is_value(f, s.caller, &head.name) {
                ExprT::Unknown
            } else {
                match self.resolve_type(f, s.caller, &path) {
                    TypeR::Repo(r) if call => {
                        if matches!(self.classes[&r].kind.as_str(), "class" | "enum") && !self.dup_fqns.contains(&r) {
                            ExprT::Repo(r)
                        } else {
                            ExprT::Unknown
                        }
                    }
                    TypeR::Repo(r) => self.value_of_class(&r),
                    _ => ExprT::Unknown,
                }
            }
        } else if !head.call {
            self.name_type(f, s, &head.name)
        } else {
            let site = Site {
                kind: "call".into(),
                name: head.name.clone(),
                receiver: Receiver::None,
                start: s.start,
                end: s.end,
                line: s.line,
                caller: s.caller,
                in_lambda: s.in_lambda,
                local_fun: None,
                shadowed: false,
                lambda: s.lambda,
                lambda_arity: None,
                param: None,
                given: None,
            };
            if STD_FACTORIES.contains(&head.name.as_str()) && self.stdlib_proven(f, &site) {
                ExprT::Std(None)
            } else {
                match self.resolve(f, &site) {
                    Res::Edge((ff, ii), _) => {
                        let d = self.model(ff).decls[ii].clone();
                        if matches!(d.kind.as_str(), "class" | "enum") {
                            self.decl_fqn.get(&(ff, ii)).filter(|c| !self.dup_fqns.contains(*c)).cloned().map_or(ExprT::Unknown, ExprT::Repo)
                        } else if d.kind == "function" {
                            self.decl_type(ff, ii)
                        } else {
                            ExprT::Unknown
                        }
                    }
                    Res::Unresolved(_) => ExprT::Unknown,
                }
            }
        };
        for link in &chain[rest..] {
            t = match t {
                ExprT::Unknown => return ExprT::Unknown,
                ExprT::Std(element) => {
                    if link.call && STD_OPS.contains(&link.name.as_str()) && self.std_fun_proven(f, &link.name) {
                        // only the operations that keep the element keep it
                        ExprT::Std(element.filter(|_| STD_KEEP_ELEM.contains(&link.name.as_str())))
                    } else {
                        ExprT::Unknown
                    }
                }
                ExprT::Repo(c) => self.link_type(&c, link),
            };
        }
        t
    }

    /// The type of `.name` / `.name(…)` on the repository class `c`.
    fn link_type(&mut self, c: &str, link: &Link) -> ExprT {
        let name = link.name.as_str();
        if upper(name) {
            let Some(n) = self.classes[c].nested.get(name).cloned() else { return ExprT::Unknown };
            if link.call {
                return if matches!(self.classes[&n].kind.as_str(), "class" | "enum") && !self.dup_fqns.contains(&n) { ExprT::Repo(n) } else { ExprT::Unknown };
            }
            return self.value_of_class(&n);
        }
        if !link.call {
            return match self.class_prop(c, name, false) {
                Ok(Some(t)) => t,
                _ => ExprT::Unknown,
            };
        }
        let Some(h) = self.hierarchy(c) else { return ExprT::Unknown };
        if h.iter().any(|k| self.classes[k].props.contains(name) || self.model(self.classes[k].file).decls[self.classes[k].idx].ctor_props.iter().any(|(n, _)| n == name)) {
            return ExprT::Unknown;
        }
        match self.members(c, name).as_deref() {
            Some([(f, i)]) => self.decl_type(*f, *i),
            _ => ExprT::Unknown,
        }
    }

    /// Cases (d)–(f) of for the lambda `l` of the call `s` (None: not decided here).
    fn expr_lambda_kind(&mut self, f: usize, l: &Lambda, s: &Site) -> Option<LambdaKind> {
        let name = s.name.as_str();
        let chain = l.recv.as_ref()?;
        if s.receiver == Receiver::None {
            // (f) with(e) { … }
            if name != "with" || s.shadowed || s.local_fun.is_some() || s.lambda_arity != Some(2) || !self.stdlib_proven(f, s) {
                return None;
            }
            return match self.chain_type(f, s, chain) {
                ExprT::Repo(c) => Some(LambdaKind::Receiver(c)),
                _ => Some(LambdaKind::Unknown),
            };
        }
        let scope = matches!(name, "apply" | "run" | "also" | "let" | "takeIf" | "takeUnless");
        let std_lambda = (STD_LAMBDA.contains(&name) && !l.args)
            || (matches!(name, "fold" | "foldIndexed") && s.lambda_arity == Some(2))
            || (name == "joinToString" && s.lambda_arity.is_some());
        if !(scope || std_lambda) || !self.std_fun_proven(f, name) {
            return None;
        }
        let t = self.chain_type(f, s, chain);
        if std_lambda {
            return matches!(t, ExprT::Std(_)).then_some(LambdaKind::Transparent);
        }
        if l.args {
            return None;
        }
        match t {
            ExprT::Repo(c) => {
                let h = self.hierarchy(&c)?;
                if h.iter().any(|k| self.classes[k].members.contains_key(name) || self.classes[k].props.contains(name)) {
                    return None;
                }
                Some(if matches!(name, "apply" | "run") { LambdaKind::Receiver(c) } else { LambdaKind::Transparent })
            }
            ExprT::Std(_) if !matches!(name, "apply" | "run") => Some(LambdaKind::Transparent),
            _ => None,
        }
    }

    /// what the lambda `li` of file `f` does to the implicit receivers (memoized).
    fn lambda_kind(&mut self, f: usize, li: usize) -> LambdaKind {
        if let Some(k) = self.lambda_kinds.get(&(f, li)) {
            return k.clone();
        }
        self.lambda_kinds.insert((f, li), LambdaKind::Unknown);
        let k = self.lambda_kind_uncached(f, li);
        self.lambda_kinds.insert((f, li), k.clone());
        k
    }

    fn lambda_kind_uncached(&mut self, f: usize, li: usize) -> LambdaKind {
        let l = self.model(f).lambdas[li].clone();
        let Some(s) = l.call.clone().filter(|_| !l.object) else { return LambdaKind::Unknown };
        // written receivers, `with`, stdlib collection lambdas
        if let Some(k) = self.expr_lambda_kind(f, &l, &s) {
            return k;
        }
        if s.receiver == Receiver::None && TRANSPARENT.contains(&s.name.as_str()) {
            return if !l.args && !s.shadowed && s.local_fun.is_none() && self.stdlib_proven(f, &s) {
                LambdaKind::Transparent
            } else {
                LambdaKind::Unknown
            };
        }
        let Res::Edge((ff, ii), _) = self.resolve(f, &s) else { return LambdaKind::Unknown };
        let d = self.model(ff).decls[ii].clone();
        if d.kind != "function" {
            return LambdaKind::Unknown;
        }
        match d.last_fn_param.as_deref() {
            None => LambdaKind::Unknown,
            Some("") => LambdaKind::Transparent,
            Some(rec) => {
                let path = base_type(rec);
                if rec.trim().ends_with('?') || path.is_empty() || (path.len() == 1 && d.type_params.contains(&path[0])) {
                    return LambdaKind::Unknown;
                }
                match self.resolve_type(ff, d.parent, &path) {
                    TypeR::Repo(r) if !self.dup_fqns.contains(&r) => LambdaKind::Receiver(r),
                    TypeR::External => {
                        // a stdlib collection receiver
                        let tparams = self.type_params_around(ff, Some(ii));
                        match self.written_type(ff, d.parent, rec, &tparams) {
                            ExprT::Std(_) => LambdaKind::Std,
                            _ => LambdaKind::Unknown,
                        }
                    }
                    _ => LambdaKind::Unknown,
                }
            }
        }
    }

    /// the unqualified call `s` of a scope function is the stdlib one.
    fn stdlib_proven(&mut self, f: usize, s: &Site) -> bool {
        let name = s.name.as_str();
        if self.names.contains(name) {
            return false;
        }
        for imp in self.model(f).imports.clone() {
            let full = imp.path.join(".");
            if !imp.star && imp.alias.as_deref().unwrap_or(imp.path.last().map(String::as_str).unwrap_or("")) == name {
                return false;
            }
            let known = self.packages.contains(&full)
                || self.classes.contains_key(&full)
                || full.starts_with("java.")
                || full.starts_with("javax.")
                || full == "kotlin"
                || full.starts_with("kotlin.");
            if imp.star && !known {
                return false;
            }
        }
        let Some(levels) = self.levels(f, s) else { return false };
        for level in levels {
            let Level::Class(c) = level else { return false };
            let Some(h) = self.hierarchy(&c) else { return false };
            if h.iter().any(|k| self.classes[k].members.contains_key(name) || self.classes[k].props.contains(name)) {
                return false;
            }
        }
        true
    }

    /// the level of an extension receiver `T` (a repository class, not nullable, not a type
    /// parameter).
    fn ext_level(&mut self, f: usize, i: usize) -> Level {
        let d = self.model(f).decls[i].clone();
        let rec = d.receiver.as_deref().unwrap_or("").trim().to_string();
        let path = base_type(&rec);
        if rec.ends_with('?') || path.is_empty() || (path.len() == 1 && d.type_params.contains(&path[0])) {
            return Level::Unknown;
        }
        match self.resolve_type(f, d.parent, &path) {
            TypeR::Repo(r) if !self.dup_fqns.contains(&r) => Level::Class(r),
            _ => Level::Unknown,
        }
    }

    /// the implicit receivers of a site, innermost first (None under a local declaration).
    fn levels(&mut self, f: usize, s: &Site) -> Option<Vec<Level>> {
        let mut out = Vec::new();
        let mut li = s.lambda;
        while let Some(i) = li {
            match self.lambda_kind(f, i) {
                LambdaKind::Receiver(r) => out.push(Level::Class(r)),
                LambdaKind::Std => out.push(Level::Std),
                LambdaKind::Transparent => {}
                LambdaKind::Unknown => out.push(Level::Unknown),
            }
            li = self.model(f).lambdas[i].parent;
        }
        let mut boundary = false;
        for i in self.ancestors(f, s.caller) {
            let d = self.model(f).decls[i].clone();
            if d.local {
                return None;
            }
            if !CLASS_KINDS.contains(&d.kind.as_str()) {
                if d.receiver.is_some() {
                    let level = self.ext_level(f, i);
                    out.push(level);
                }
                continue;
            }
            let c = self.decl_fqn.get(&(f, i)).cloned()?;
            let (kind, companion, inner) = {
                let info = &self.classes[&c];
                (info.kind.clone(), info.companion.clone(), info.inner)
            };
            if !boundary || matches!(kind.as_str(), "object" | "companion") {
                out.push(Level::Class(c.clone()));
            }
            if let Some(comp) = companion {
                out.push(Level::Class(comp));
            }
            for sc in self.hierarchy(&c).unwrap_or_default() {
                if let Some(comp) = self.classes[&sc].companion.clone() {
                    if !out.contains(&Level::Class(comp.clone())) {
                        out.push(Level::Class(comp));
                    }
                }
            }
            if !inner {
                boundary = true;
            }
        }
        Some(out)
    }

    /// the site is in a lambda or in the body of a member extension.
    fn tower_context(&self, f: usize, s: &Site) -> bool {
        if s.lambda.is_some() {
            return true;
        }
        let ancestors = self.ancestors(f, s.caller);
        let decls = &self.model(f).decls;
        ancestors.iter().any(|&i| !CLASS_KINDS.contains(&decls[i].kind.as_str()) && decls[i].receiver.is_some())
            && ancestors.iter().any(|&i| CLASS_KINDS.contains(&decls[i].kind.as_str()))
    }

    /// `f(…)` resolved over the receiver levels (members, member extensions of the dispatch
    /// levels, applicable top-level extensions), then the top-level rules.
    fn tower(&mut self, f: usize, s: &Site) -> Res {
        let name = s.name.as_str();
        let implicit = Res::Unresolved("implicit_receiver");
        let Some(levels) = self.levels(f, s) else { return implicit };
        for level in &levels {
            let Level::Class(c) = level else { return implicit };
            let Some(h) = self.hierarchy(c) else { return implicit };
            match self.members(c, name) {
                Some(ms) if ms.len() == 1 => return Res::Edge(ms[0], "kotlin_member_v1"),
                Some(ms) if !ms.is_empty() => return self.by_arity(&ms, s).map_or(Res::Unresolved("overload"), |d| Res::Edge(d, "kotlin_member_v1")),
                _ => {}
            }
            if h.iter().any(|k| self.has_property(k, name) || self.classes[k].nested.contains_key(name)) {
                return implicit;
            }
            let candidates: Vec<(usize, usize, Vec<String>)> = self.ext_funs.get(name).cloned().unwrap_or_default();
            for dispatch in &levels {
                let Level::Class(dc) = dispatch else { return implicit };
                let Some(dh) = self.hierarchy(dc) else { return implicit };
                let mut applicable = Vec::new();
                for (fi, ii, path) in &candidates {
                    let Some(parent) = self.model(*fi).decls[*ii].parent else { continue };
                    if !self.decl_fqn.get(&(*fi, parent)).is_some_and(|p| dh.contains(p)) {
                        continue;
                    }
                    match self.ext_applies(&h, *fi, *ii, path) {
                        None => return implicit,
                        Some(true) => applicable.push((*fi, *ii)),
                        Some(false) => {}
                    }
                }
                match applicable.len() {
                    0 => {}
                    1 => return Res::Edge(applicable[0], "kotlin_member_extension_v1"),
                    _ => {
                        return match self.most_specific(&applicable) {
                            Some(r) => Res::Edge(r, "kotlin_member_extension_v1"),
                            None => Res::Unresolved("ambiguous_extension"),
                        }
                    }
                }
            }
            if ANY_EXT.contains(&name) {
                return Res::Unresolved("extension");
            }
            for (fi, ii, path) in &candidates {
                if self.model(*fi).decls[*ii].parent.is_none() && self.ext_applies(&h, *fi, *ii, path) != Some(false) {
                    return Res::Unresolved("extension");
                }
            }
        }
        self.top_level(f, s)
    }

    fn unqualified(&mut self, f: usize, s: &Site) -> Res {
        let name = s.name.as_str();
        if s.kind == "call" && s.shadowed {
            return Res::Unresolved("local_variable");
        }
        if let Some(lf) = s.local_fun {
            return Res::Edge((f, lf), "kotlin_local_v1");
        }
        let up = upper(name);
        // in a lambda or a member extension body the receiver levels decide
        if s.kind == "call" && !up && self.tower_context(f, s) {
            return self.tower(f, s);
        }
        // A-KT-1: an uppercase name is not a member or extension of an unknown implicit
        // receiver (lambda, class with external supertypes).
        if s.in_lambda && !up {
            return Res::Unresolved("implicit_receiver");
        }
        let recs = match self.receivers(f, s.caller) {
            Some(r) => r,
            None if !up => return self.extension_receiver_call(f, s),
            None => Vec::new(),
        };
        for c in recs {
            let closed = self.hierarchy(&c);
            if closed.is_none() && !up {
                return Res::Unresolved("implicit_receiver");
            }
            let r = if closed.is_some() {
                self.member_of(&c, s)
            } else {
                let mut seen = HashSet::new();
                let part = self.repo_part(&c, &mut seen);
                let ms: Vec<DeclRef> = part.iter().flat_map(|k| self.classes[k].members.get(name).cloned().unwrap_or_default()).collect();
                match ms.len() {
                    0 => None,
                    1 => Some(Res::Edge(ms[0], "kotlin_member_v1")),
                    _ => Some(self.by_arity(&ms, s).map_or(Res::Unresolved("overload"), |d| Res::Edge(d, "kotlin_member_v1"))),
                }
            };
            if let Some(r) = r {
                return r;
            }
            if up {
                let mut seen = HashSet::new();
                for k in self.repo_part(&c, &mut seen) {
                    if let Some(n) = self.classes[&k].nested.get(name).cloned() {
                        return self.ctor_edge(&n);
                    }
                }
            } else {
                let h = closed.unwrap_or_default();
                // `f(…)` with a property `f` of the receiver calls its value, not a function further out
                if h.iter().any(|k| self.has_property(k, name)) {
                    return Res::Unresolved("implicit_receiver");
                }
                if ANY_EXT.contains(&name) {
                    return Res::Unresolved("extension");
                }
                for (fi, ii, path) in self.ext_funs.get(name).cloned().unwrap_or_default() {
                    if self.extension_applies(&h, fi, ii, &path) {
                        return Res::Unresolved("extension");
                    }
                }
            }
        }
        self.top_level(f, s)
    }

    /// Top level: explicit imports, package, star imports, defaults.
    fn top_level(&mut self, f: usize, s: &Site) -> Res {
        let name = s.name.as_str();
        let pkg = self.pkg(f);
        for imp in self.model(f).imports.clone() {
            if !imp.star && imp.alias.as_deref().unwrap_or(imp.path.last().unwrap()) == name {
                let full = imp.path.join(".");
                // the package also declares the name; an inapplicable import
                // candidate falls through to it (overload resolution, not modelled)
                if imp.path[..imp.path.len() - 1].join(".") != pkg
                    && (self.pkg_funs.contains_key(&(pkg.clone(), name.to_string())) || self.pkg_classes.contains_key(&(pkg.clone(), name.to_string())))
                {
                    return Res::Unresolved("overload");
                }
                if self.classes.contains_key(&full) {
                    return self.ctor_edge(&full);
                }
                let owner = imp.path[..imp.path.len() - 1].join(".");
                if self.classes.get(&owner).is_some_and(|c| matches!(c.kind.as_str(), "object" | "companion")) {
                    // `import pkg.Object.member`
                    return match self.members(&owner, imp.path.last().unwrap()) {
                        None => Res::Unresolved("external_supertype"),
                        Some(ms) if ms.len() == 1 => Res::Edge(ms[0], "kotlin_object_member_v1"),
                        Some(ms) if ms.is_empty() => Res::Unresolved("not_member"),
                        Some(ms) => self.by_arity(&ms, s).map_or(Res::Unresolved("overload"), |d| Res::Edge(d, "kotlin_object_member_v1")),
                    };
                }
                let cands = self.fq_funs.get(&full).cloned().unwrap_or_default();
                return match cands.len() {
                    1 => Res::Edge(cands[0], "kotlin_top_level_v1"),
                    0 => Res::Unresolved("external"),
                    _ => self.by_arity(&cands, s).map_or(Res::Unresolved("overload"), |d| Res::Edge(d, "kotlin_top_level_v1")),
                };
            }
        }
        let funs = self.pkg_funs.get(&(pkg.clone(), name.to_string())).cloned().unwrap_or_default();
        let cls = self.pkg_classes.get(&(pkg, name.to_string())).cloned();
        if !funs.is_empty() || cls.is_some() {
            if !funs.is_empty() && cls.is_some() {
                return Res::Unresolved("overload");
            }
            if let Some(c) = cls {
                return self.ctor_edge(&c);
            }
            return if funs.len() == 1 {
                Res::Edge(funs[0], "kotlin_top_level_v1")
            } else {
                self.by_arity(&funs, s).map_or(Res::Unresolved("overload"), |d| Res::Edge(d, "kotlin_top_level_v1"))
            };
        }
        let mut found: Vec<Result<DeclRef, String>> = Vec::new();
        let mut external_star = false;
        for imp in self.model(f).imports.clone() {
            if imp.star {
                let full = imp.path.join(".");
                if self.packages.contains(&full) {
                    found.extend(self.pkg_funs.get(&(full.clone(), name.to_string())).cloned().unwrap_or_default().into_iter().map(Ok));
                    if let Some(c) = self.pkg_classes.get(&(full, name.to_string())) {
                        found.push(Err(c.clone()));
                    }
                } else if let Some(c) = self.classes.get(&full) {
                    if let Some(n) = c.nested.get(name) {
                        found.push(Err(n.clone()));
                    }
                } else {
                    external_star = true;
                }
            }
        }
        match found.len() {
            1 => match found.pop().unwrap() {
                Ok(d) => Res::Edge(d, "kotlin_top_level_v1"),
                Err(c) => self.ctor_edge(&c),
            },
            0 => Res::Unresolved(if external_star { "star_import" } else { "external" }),
            _ => {
                // functions only (no class competes)
                let funs: Option<Vec<DeclRef>> = found.iter().map(|x| x.as_ref().ok().copied()).collect();
                funs.and_then(|fs| self.by_arity(&fs, s)).map_or(Res::Unresolved("overload"), |d| Res::Edge(d, "kotlin_top_level_v1"))
            }
        }
    }
}

/// what a type name written in a Kotlin file names, for the static evaluator of the common pass.
pub(crate) enum TypeName {
    Class((usize, usize)),
    /// Several declarations of one full name: `expect` and `actual`, or modules with a class of that name.
    Many(Vec<(usize, usize)>),
    Alias((usize, usize)),
    /// Not a declaration of the repository: the imported path when an import names it, else the name as written.
    External(String),
    Unknown,
}

/// the top-level declarations one scope level of a file gives a simple name.
pub(crate) struct Visible {
    pub(crate) decls: Vec<(usize, usize)>,
    /// An import of this level names something outside the repository, or a star import may.
    pub(crate) external: bool,
    /// An explicit import of a declaration of the Kotlin or Java library.
    pub(crate) library: bool,
    pub(crate) star: bool,
}

impl Resolver {
    /// The resolver of every Kotlin file of the graph and the graph node of each declaration.
    pub(crate) fn from_graph(graph: &CodeGraph) -> (Resolver, HashMap<(String, usize), NodeId>) {
        let mut files = Vec::new();
        let mut decl_nodes = HashMap::new();
        for (id, node) in graph.iter_nodes() {
            let p = &node.properties;
            if p.get_string("language") != Some("kotlin") {
                continue;
            }
            let Some(path) = p.get_string("path") else { continue };
            if node.node_type == NodeType::CodeFile {
                if let Some(model) = p.get_string("kotlin_model").and_then(|m| serde_json::from_str::<Model>(m).ok()) {
                    files.push((path.to_string(), model));
                }
            }
            if let Some(d) = p.get_int("kotlin_decl") {
                decl_nodes.insert((path.to_string(), d as usize), id);
            }
        }
        (Resolver::new(files), decl_nodes)
    }

    /// The classes declared more than once: their full name and their declarations.
    pub(crate) fn duplicates(&self) -> impl Iterator<Item = (&String, &Vec<DeclRef>)> {
        self.class_decls.iter().filter(|(_, l)| l.len() > 1)
    }

    pub(crate) fn file_count(&self) -> usize {
        self.files.len()
    }

    pub(crate) fn decls(&self, f: usize) -> &[codegraph_kotlin::model::Decl] {
        &self.model(f).decls
    }

    /// The type `names` written in file `f` inside the declaration `scope`: nested types, imports, the package, star
    /// imports, then the `typealias` declarations by the same levels.
    pub(crate) fn type_name(&mut self, f: usize, scope: Option<usize>, names: &[String]) -> TypeName {
        let external = |r: &Resolver| {
            let first = &names[0];
            let import = r.model(f).imports.iter().find(|i| !i.star && i.alias.as_deref().or(i.path.last().map(String::as_str)) == Some(first));
            let head = import.map_or_else(|| first.clone(), |i| i.path.join("."));
            TypeName::External(std::iter::once(head).chain(names[1..].iter().cloned()).collect::<Vec<_>>().join("."))
        };
        match self.resolve_type(f, scope, names) {
            TypeR::Repo(fqn) if self.dup_fqns.contains(&fqn) => TypeName::Many(self.class_decls[&fqn].clone()),
            TypeR::Repo(fqn) => {
                let info = &self.classes[&fqn];
                TypeName::Class((info.file, info.idx))
            }
            TypeR::External if names.len() == 1 => {
                for level in self.visible(f, &names[0]) {
                    let aliases: Vec<_> = level.decls.iter().copied().filter(|&(g, i)| self.model(g).decls[i].kind == "typealias").collect();
                    match aliases.as_slice() {
                        [one] => return TypeName::Alias(*one),
                        [] => {}
                        _ => return TypeName::Unknown,
                    }
                }
                external(self)
            }
            TypeR::External => external(self),
            TypeR::Unknown(_) => TypeName::Unknown,
        }
    }

    /// The top-level declarations `name` may name in file `f`, nearest scope level first: explicit imports, the package,
    /// star imports. A `private` declaration is visible in its own file only.
    pub(crate) fn visible(&self, f: usize, name: &str) -> Vec<Visible> {
        let seen = |g: usize, i: usize| g == f || !self.model(g).decls[i].private;
        let in_package = |pkg: &str, name: &str| -> Vec<(usize, usize)> {
            self.top.get(&(pkg.to_owned(), name.to_owned())).into_iter().flatten().copied().filter(|&(g, i)| seen(g, i)).collect()
        };
        let mut explicit = Visible { decls: Vec::new(), external: false, library: false, star: false };
        let mut named = false;
        for imp in self.model(f).imports.iter().filter(|i| !i.star && i.alias.as_deref().or(i.path.last().map(String::as_str)) == Some(name)) {
            named = true;
            let (owner, last) = (imp.path[..imp.path.len() - 1].join("."), imp.path.last().unwrap());
            let mut found = in_package(&owner, last);
            found.extend(self.declared_in(&owner, last));
            let library = ["kotlin.", "java.", "javax."].iter().any(|p| owner.starts_with(p) || owner == p.trim_end_matches('.'));
            explicit.external |= found.is_empty() && !library;
            explicit.library |= found.is_empty() && library;
            explicit.decls.extend(found);
        }
        let mut out = Vec::new();
        if named {
            out.push(explicit);
        }
        let pkg = self.pkg(f);
        out.push(Visible { decls: in_package(&pkg, name), external: false, library: false, star: false });
        let mut stars = Visible { decls: Vec::new(), external: false, library: false, star: true };
        for imp in self.model(f).imports.iter().filter(|i| i.star) {
            let full = imp.path.join(".");
            if self.packages.contains(&full) {
                if full != pkg {
                    stars.decls.extend(in_package(&full, name));
                }
            } else if self.classes.contains_key(&full) {
                stars.decls.extend(self.declared_in(&full, name).into_iter().filter(|&(g, i)| self.model(g).decls[i].kind == "function" && self.model(g).decls[i].receiver.is_none()));
            } else if !full.starts_with("java.") && !full.starts_with("javax.") && !full.starts_with("kotlin") {
                stars.external = true;
            }
        }
        out.push(stars);
        out
    }

    /// The functions and properties `name` of a class, in every declaration of it.
    fn declared_in(&self, class: &str, name: &str) -> Vec<(usize, usize)> {
        self.class_decls.get(class).into_iter().flatten().flat_map(|&(g, idx)| {
            let decls = &self.model(g).decls;
            (0..decls.len()).filter(move |&i| decls[i].parent == Some(idx) && decls[i].name == name && !decls[i].local && decls[i].entry.is_none() && matches!(decls[i].kind.as_str(), "function" | "property")).map(move |i| (g, i))
        }).collect()
    }

    /// The class an explicit import takes `name` from (`import p.E.CONSTANT`) and the member's own name.
    pub(crate) fn imported_from(&self, f: usize, name: &str) -> Option<((usize, usize), String)> {
        let imp = self.model(f).imports.iter().find(|i| !i.star && i.alias.as_deref().or(i.path.last().map(String::as_str)) == Some(name))?;
        let info = self.classes.get(&imp.path[..imp.path.len() - 1].join("."))?;
        Some(((info.file, info.idx), imp.path.last()?.clone()))
    }

    /// The top-level declarations `name` of the package `pkg`.
    pub(crate) fn package_members(&self, pkg: &str, name: &str) -> Vec<(usize, usize)> {
        self.top.get(&(pkg.to_owned(), name.to_owned())).cloned().unwrap_or_default()
    }
}

/// Kotlin: every annotation use
/// (`annotation_uses`; a use-site target `@field:`/`@get:`/`@param:`… is dropped) is resolved as a type from the
/// declaration's scope (package, imports, nested types): a repository class gives `References` owner → it
/// (`kotlin_annotation_v1`). Recomputed on every pass.
fn annotations(graph: &mut CodeGraph, resolver: &mut Resolver, decl_nodes: &HashMap<(String, usize), NodeId>) {
    const RESOLVER: &str = "kotlin_annotation_v1";
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let file_of: HashMap<String, usize> = (0..resolver.files.len()).map(|f| (resolver.path(f).to_string(), f)).collect();
    let owners: Vec<(NodeId, usize, Option<usize>, String)> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("kotlin"))
        .filter_map(|(id, n)| {
            let f = *file_of.get(n.properties.get_string("path")?)?;
            Some((id, f, n.properties.get_int("kotlin_decl").map(|d| d as usize), n.properties.get_string("annotation_uses")?.to_owned()))
        })
        .collect();
    let mut edges: std::collections::BTreeMap<(NodeId, NodeId), (String, std::collections::BTreeSet<String>)> = Default::default();
    for (owner, f, decl, raw) in owners {
        for u in serde_json::from_str::<Vec<serde_json::Value>>(&raw).unwrap_or_default() {
            let (Some(text), Some(element)) = (u["annotation"].as_str(), u["element"].as_str()) else { continue };
            let text = text.trim().trim_start_matches('@');
            let text = &text[..text.find('(').unwrap_or(text.len())];
            // `@field:Ann` / `@get:Ann`: the use-site target is not part of the name
            let name: String = text.rsplit_once(':').map_or(text, |(_, n)| n).chars().filter(|c| !c.is_whitespace()).collect();
            let names: Vec<String> = name.split('.').map(str::to_owned).collect();
            if names.iter().any(String::is_empty) {
                continue;
            }
            let TypeR::Repo(fqn) = resolver.resolve_type(f, decl, &names) else { continue };
            let Some(info) = resolver.classes.get(&fqn) else { continue };
            let Some(&target) = decl_nodes.get(&(resolver.path(info.file).to_string(), info.idx)) else { continue };
            if target != owner {
                edges.entry((owner, target)).or_insert_with(|| (name.clone(), Default::default())).1.insert(element.to_owned());
            }
        }
    }
    for ((from, to), (name, elements)) in edges {
        let props = PropertyMap::new()
            .with("resolver", RESOLVER)
            .with("resolved_by", RESOLVER)
            .with("resolution_status", "resolved_static")
            .with("binding", name)
            .with("annotated_elements", elements.into_iter().collect::<Vec<String>>());
        let _ = graph.add_edge(from, to, EdgeType::References, props);
    }
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let mut files = Vec::new();
    let mut decl_nodes: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut callers = Vec::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if p.get_string("language") != Some("kotlin") {
            continue;
        }
        let Some(path) = p.get_string("path") else { continue };
        if node.node_type == NodeType::CodeFile {
            if let Some(model) = p.get_string("kotlin_model").and_then(|m| serde_json::from_str::<Model>(m).ok()) {
                files.push((path.to_string(), model));
            }
        }
        if let Some(d) = p.get_int("kotlin_decl") {
            decl_nodes.insert((path.to_string(), d as usize), id);
        }
        if p.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if files.is_empty() {
        return;
    }
    let mut resolver = Resolver::new(files);
    annotations(graph, &mut resolver, &decl_nodes);
    // Extends (to a class) / Implements (to an interface), idempotent
    for ((sf, si), (tf, ti), interface) in resolver.supertype_edges() {
        let (Some(&from), Some(&to)) = (decl_nodes.get(&(resolver.path(sf).to_string(), si)), decl_nodes.get(&(resolver.path(tf).to_string(), ti))) else { continue };
        let kind = if interface { EdgeType::Implements } else { EdgeType::Extends };
        let exists = graph.get_edges_between(from, to).unwrap_or_default().into_iter().any(|e| graph.get_edge(e).is_ok_and(|e| e.edge_type == kind));
        if !exists {
            let props = PropertyMap::new()
                .with("resolver", "kotlin_supertype_v1")
                .with("resolved_by", "kotlin_supertype")
                .with("resolution_status", "resolved_static");
            let _ = graph.add_edge(from, to, kind, props);
        }
    }
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let Some(path) = node.properties.get_string("path").map(str::to_owned) else { continue };
        let Some(f) = resolver.file_index(&path) else { continue };
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("kotlin_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let Ok(s) = serde_json::from_value::<Site>(site["kotlin_site"].clone()) else {
                site["reason"] = "invalid".into();
                remaining.push(site);
                continue;
            };
            // a function used as a value is no call (a graph of an older parser still lists it)
            if s.kind == "reference" {
                continue;
            }
            match resolver.resolve(f, &s) {
                Res::Unresolved(reason) => {
                    site["reason"] = reason.into();
                    remaining.push(site);
                }
                Res::Edge((tf, ti), resolver_name) => {
                    let Some(&target) = decl_nodes.get(&(resolver.path(tf).to_string(), ti)) else {
                        site["reason"] = "missing_target".into();
                        remaining.push(site);
                        continue;
                    };
                    let mut props = PropertyMap::new()
                        .with("resolver_evidence_version", 1i64)
                        .with("resolution_status", "resolved_static")
                        .with("resolver", resolver_name)
                        .with("resolved_by", resolver_name.trim_end_matches("_v1"))
                        .with("is_direct", "true")
                        .with("call_site_callee", s.name.clone())
                        .with("call_site_kind", s.kind.clone())
                        .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
                    for (source, destination) in [("line", "call_site_line"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
                        if let Some(value) = site[source].as_i64() {
                            props = props.with(destination, value);
                        }
                    }
                    let _ = graph.add_edge(caller, target, EdgeType::Calls, props);
                }
            }
        }
        if !changed {
            continue;
        }
        let names: Vec<String> = remaining.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).fold(Vec::new(), |mut acc, n| {
            if !acc.contains(&n) {
                acc.push(n);
            }
            acc
        });
        let props = node.properties.clone().with("unresolved_calls", names).with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        let _ = graph.update_node_properties(caller, props);
    }
}

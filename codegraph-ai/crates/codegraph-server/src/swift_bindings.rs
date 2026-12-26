// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Swift call sites resolved
//! along the compiler's name lookup inside the SwiftPM targets of the repository. A file
//! belongs to the target whose directory contains it (manifest variants must agree);
//! outside a target nothing is resolved. Names are looked up in the locals, the members of
//! the enclosing types (their declaration, the extensions visible from the file, the
//! superclasses and protocols of the repository), then at the top level of the module and of
//! the imported repository modules. Overloads are chosen by argument labels, defaults,
//! variadics and trailing closures. An edge needs a statically dispatched target:
//! initializers, struct/enum/actor members, extension members, `final`/`static`/`private`
//! class members, `super` calls, free functions. A-SW-1: a type or module outside the
//! repository does not declare a function with the full name of the repository function
//! the lookup reaches.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Deserialize, Clone)]
struct Import {
    module: String,
    testable: bool,
}

#[derive(Deserialize, Clone)]
struct TypeDecl {
    name: String,
    kind: String,
    outer: Option<usize>,
    inherits: Vec<String>,
    is_final: bool,
    visibility: String,
    /// properties
    members: Vec<String>,
    cases: Vec<String>,
    #[serde(default)]
    case_payloads: Vec<(String, Vec<String>)>,
    #[serde(default)]
    stored_types: Vec<(String, String)>,
    nested: Vec<String>,
    aliases: Vec<String>,
    #[serde(default)]
    memberwise: Option<Vec<Param>>,
}

#[derive(Deserialize, Clone, PartialEq)]
struct Param {
    label: Option<String>,
    default: bool,
    variadic: bool,
    function: bool,
    alias: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Match {
    No,
    Yes,
    /// depends on whether a named type aliases a function type
    Maybe,
}

#[derive(Deserialize, Clone)]
struct Function {
    name: String,
    kind: String,
    owner: Option<usize>,
    local_of: Option<usize>,
    params: Vec<Param>,
    is_static: bool,
    is_class: bool,
    is_final: bool,
    is_override: bool,
    visibility: String,
    requirement: bool,
    has_body: bool,
    signature: String,
    #[serde(rename = "fullName")]
    full_name: String,
    #[serde(default)]
    conditions: Vec<String>,
}

#[derive(Deserialize, Clone)]
struct Target {
    name: String,
    kind: String,
    path: Option<String>,
    exclude: Vec<String>,
    sources: Option<Vec<String>>,
}

#[derive(Deserialize, Clone)]
struct Model {
    imports: Vec<Import>,
    types: Vec<TypeDecl>,
    functions: Vec<Function>,
    globals: Vec<String>,
    #[serde(default)]
    typealiases: Vec<(String, String)>,
    targets: Option<Vec<Target>>,
}

struct File {
    path: String,
    model: Model,
    functions: HashMap<usize, NodeId>,
    module: Option<usize>,
}

struct Module {
    name: String,
    package: String,
}

/// A type: declared in the repository (module, qualified name) or outside it (name).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Ty {
    Repo(usize, String),
    External(String),
}

/// (file, function index)
type Fn = (usize, usize);

const PREDEFINED: [&str; 4] = ["Sources", "Source", "src", "srcs"];
/// stdlib protocols whose extensions provide initializers with unlabeled parameters.
const INIT_PROVIDING_PROTOCOLS: [&str; 11] = [
    "RangeReplaceableCollection", "SetAlgebra", "BinaryInteger", "FixedWidthInteger", "SignedInteger", "UnsignedInteger",
    "Numeric", "BinaryFloatingPoint", "FloatingPoint", "StringProtocol", "LosslessStringConvertible",
];
/// requirements of external protocols (base names) a protocol extension may witness.
const EXTERNAL_REQUIREMENTS: [(&str, &[&str]); 16] = [
    ("SerialExecutor", &["enqueue", "asUnownedSerialExecutor", "isSameExclusiveExecutionContext", "checkIsolated", "isIsolatingCurrentContext"]),
    ("Executor", &["enqueue"]),
    ("TaskExecutor", &["enqueue", "asUnownedTaskExecutor"]),
    ("Sequence", &["makeIterator", "underestimatedCount", "withContiguousStorageIfAvailable"]),
    ("IteratorProtocol", &["next"]),
    ("AsyncSequence", &["makeAsyncIterator"]),
    ("AsyncIteratorProtocol", &["next"]),
    ("Hashable", &["hash"]),
    ("Equatable", &["=="]),
    ("Comparable", &["<", "<=", ">", ">="]),
    ("CustomStringConvertible", &["description"]),
    ("CustomDebugStringConvertible", &["debugDescription"]),
    ("Encodable", &["encode"]),
    ("Decodable", &["init"]),
    ("Collection", &["index", "distance", "formIndex"]),
    ("RawRepresentable", &["init"]),
];
/// modules that import or re-export the C library.
const C_MODULES: [&str; 9] = ["Foundation", "Glibc", "Darwin", "Musl", "Android", "Bionic", "WinSDK", "ucrt", "CRT"];

fn dir(path: &str) -> &str {
    path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

fn join(dir: &str, rest: &str) -> String {
    let rest = rest.trim_end_matches('/');
    if dir.is_empty() { rest.to_owned() } else { format!("{dir}/{rest}") }
}

fn under(path: &str, dir: &str) -> bool {
    dir.is_empty() || path == dir || path.starts_with(&format!("{dir}/"))
}

/// Swift's argument matching: labels in order; defaulted and variadic parameters may be
/// skipped; a variadic parameter takes the following unlabeled arguments; the first
/// trailing closure goes to the next parameter that needs an argument or looks like a
/// function type (SE-0286 forward scan; a defaulted parameter of a named type may be an
/// alias of one: Maybe), the others by label.
fn compatible(params: &[Param], labels: &[Option<String>], trailing: usize) -> Match {
    let explicit = &labels[..labels.len() - trailing];
    let closures = &labels[labels.len() - trailing..];
    let mut pi = 0;
    let mut ai = 0;
    let mut result = Match::Yes;
    let take_labeled = |pi: &mut usize, ai: &mut usize, args: &[Option<String>]| -> bool {
        let label = &args[*ai];
        loop {
            let Some(p) = params.get(*pi) else { return false };
            if &p.label == label {
                *pi += 1;
                *ai += 1;
                if p.variadic {
                    while *ai < args.len() && args[*ai].is_none() {
                        *ai += 1;
                    }
                }
                return true;
            }
            if p.default || p.variadic {
                *pi += 1;
                continue;
            }
            return false;
        }
    };
    while ai < explicit.len() {
        if !take_labeled(&mut pi, &mut ai, explicit) {
            return Match::No;
        }
    }
    let mut ci = 0;
    if trailing > 0 {
        // the first trailing closure is unlabeled
        loop {
            let Some(p) = params.get(pi) else { return Match::No };
            let skippable = p.default || p.variadic;
            // a defaulted function-typed parameter is skipped when a later one requires an
            // argument (SE-0286 heuristic)
            let later_required = params[pi + 1..].iter().any(|q| !(q.default || q.variadic));
            if !skippable || (p.function && !later_required) {
                pi += 1;
                ci = 1;
                break;
            }
            if p.alias && !later_required {
                result = Match::Maybe;
            }
            pi += 1;
        }
    }
    while ci < closures.len() {
        if !take_labeled(&mut pi, &mut ci, closures) {
            return Match::No;
        }
    }
    if params[pi..].iter().all(|p| p.default || p.variadic) { result } else { Match::No }
}

struct Index {
    files: Vec<File>,
    /// (module, name) -> top-level functions
    top_functions: HashMap<(usize, String), Vec<Fn>>,
    /// (module, name) of top-level variables and constants
    top_globals: HashSet<(usize, String)>,
    /// (module, alias) -> aliased type paths, one per top-level declaration (`#if` branches
    /// or files may declare it more than once)
    aliases: HashMap<(usize, String), Vec<String>>,
    modules: Vec<Module>,
    module_by_name: HashMap<String, Vec<usize>>,
    /// (module, qualified name) -> declarations (file, type index), extensions excluded
    decls: HashMap<(usize, String), Vec<(usize, usize)>>,
    /// extensions (file, type index) -> the type they extend
    extension_of: HashMap<(usize, usize), Option<Ty>>,
    /// a type -> its extensions
    extensions: HashMap<Ty, Vec<(usize, usize)>>,
}

impl Index {
    fn ty_decl(&self, f: usize, t: usize) -> &TypeDecl {
        &self.files[f].model.types[t]
    }

    fn function(&self, f: Fn) -> &Function {
        &self.files[f.0].model.functions[f.1]
    }

    /// Repository modules visible from a file: its own, then the imported ones (with
    /// `@testable`).
    fn visible_modules(&self, file: usize) -> Vec<(usize, bool)> {
        let mut out = Vec::new();
        if let Some(m) = self.files[file].module {
            out.push((m, true));
        }
        for import in &self.files[file].model.imports {
            for &m in self.module_by_name.get(&import.module).into_iter().flatten() {
                if !out.iter().any(|(o, _)| *o == m) {
                    out.push((m, import.testable));
                }
            }
        }
        out
    }

    /// Whether a declaration with this visibility in `decl_file` is visible from `file`.
    fn accessible(&self, visibility: &str, decl_file: usize, file: usize) -> bool {
        let (dm, fm) = (self.files[decl_file].module, self.files[file].module);
        match visibility {
            "private" | "fileprivate" => decl_file == file,
            "public" | "open" => true,
            "package" => dm.zip(fm).is_some_and(|(a, b)| self.modules[a].package == self.modules[b].package),
            _ => dm == fm || dm.is_some_and(|m| self.visible_modules(file).iter().any(|(v, testable)| *v == m && *testable)),
        }
    }

    /// The type a path of names denotes from a context (file, enclosing type declaration).
    /// Ok(None): not a type (a value, a module of the toolchain, unknown).
    fn resolve_type(&self, file: usize, context: Option<usize>, path: &str) -> Result<Option<Ty>, &'static str> {
        let mut segments: Vec<&str> = path.split('.').collect();
        let first = segments.remove(0);
        let mut current = self.lookup_type_name(file, context, first)?;
        // `Module.Type`: a repository module name that is not a type
        if matches!(current, Some(Ty::External(_))) && !segments.is_empty() {
            if let Some(&m) = self.visible_modules(file).iter().map(|(m, _)| m).find(|m| self.modules[**m].name == first) {
                let seg = segments.remove(0);
                current = self.decls.contains_key(&(m, seg.to_owned())).then(|| Ty::Repo(m, seg.to_owned()));
                if current.is_none() {
                    return Ok(None);
                }
            }
        }
        for seg in segments {
            current = match current {
                Some(Ty::Repo(m, q)) => {
                    let nested = format!("{q}.{seg}");
                    if self.decls.contains_key(&(m, nested.clone())) {
                        Some(Ty::Repo(m, nested))
                    } else {
                        // not a nested type: a static member (a value)
                        return Ok(None);
                    }
                }
                Some(Ty::External(n)) => Some(Ty::External(format!("{n}.{seg}"))),
                None => return Ok(None),
            };
        }
        Ok(current)
    }

    /// One name: nested types of the enclosing types (and of their repository ancestors),
    /// then the module's types, then the imported repository modules' types; an uppercase
    /// name found nowhere is a type outside the repository.
    fn lookup_type_name(&self, file: usize, context: Option<usize>, name: &str) -> Result<Option<Ty>, &'static str> {
        let mut ctx = context;
        while let Some(c) = ctx {
            if let Some(owner) = self.context_type(file, c) {
                if let Ty::Repo(m, q) = &owner {
                    let nested = format!("{q}.{name}");
                    if self.decls.contains_key(&(*m, nested.clone())) {
                        return Ok(Some(Ty::Repo(*m, nested)));
                    }
                    for (vm, _) in self.visible_modules(file) {
                        if self.decls.contains_key(&(vm, nested.clone())) {
                            return Ok(Some(Ty::Repo(vm, nested)));
                        }
                    }
                }
            }
            ctx = self.files[file].model.types[c].outer;
        }
        // a top-level type alias of the module or of an imported module
        for (m, _) in self.visible_modules(file) {
            if let Some(targets) = self.aliases.get(&(m, name.to_owned())) {
                // one type for every declaration, else an ambiguous alias (order-independent)
                if let [target] = targets.as_slice() {
                    return self.resolve_type(file, None, target);
                }
                let mut found: Option<Ty> = None;
                for target in targets {
                    match self.resolve_type(file, None, target) {
                        Ok(Some(t)) if found.as_ref().is_none_or(|f| *f == t) => found = Some(t),
                        _ => return Err("conditional_alias"),
                    }
                }
                return Ok(found);
            }
        }
        let mut found: Vec<Ty> = Vec::new();
        for (i, (m, testable)) in self.visible_modules(file).into_iter().enumerate() {
            if let Some(decls) = self.decls.get(&(m, name.to_owned())) {
                let visible = decls.iter().any(|&(f, t)| i == 0 || testable || matches!(self.ty_decl(f, t).visibility.as_str(), "public" | "open" | "package"));
                if visible {
                    if i == 0 {
                        // the module's own types shadow the imported ones
                        return Ok(Some(Ty::Repo(m, name.to_owned())));
                    }
                    found.push(Ty::Repo(m, name.to_owned()));
                }
            }
        }
        match found.len() {
            0 if name.chars().next().is_some_and(|c| c.is_uppercase()) => Ok(Some(Ty::External(name.to_owned()))),
            0 => Ok(None),
            1 => Ok(found.pop()),
            _ => Err("ambiguous"),
        }
    }

    /// The type a type declaration or extension of a file stands for.
    fn context_type(&self, file: usize, t: usize) -> Option<Ty> {
        let decl = self.ty_decl(file, t);
        if decl.kind == "extension" {
            return self.extension_of.get(&(file, t)).cloned().flatten();
        }
        Some(Ty::Repo(self.files[file].module?, decl.name.clone()))
    }

    /// The declarations of a repository type: the primary declaration(s) and the extensions
    /// visible from a file.
    fn parts(&self, ty: &Ty, file: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        if let Ty::Repo(m, q) = ty {
            out.extend(self.decls.get(&(*m, q.clone())).into_iter().flatten().copied());
        }
        let visible: Vec<usize> = self.visible_modules(file).into_iter().map(|(m, _)| m).collect();
        for &(f, t) in self.extensions.get(ty).into_iter().flatten() {
            if self.files[f].module.is_some_and(|m| visible.contains(&m)) {
                out.push((f, t));
            }
        }
        out
    }

    fn kind_of(&self, ty: &Ty) -> Option<String> {
        match ty {
            Ty::Repo(m, q) => self.decls.get(&(*m, q.clone())).and_then(|d| d.first()).map(|&(f, t)| self.ty_decl(f, t).kind.clone()),
            Ty::External(_) => None,
        }
    }

    /// The ancestors of a type in lookup order: superclasses (nearest first), then the
    /// protocols it conforms to (transitively); whether one is outside the repository.
    fn ancestors(&self, ty: &Ty, file: usize) -> (Vec<Ty>, Vec<Ty>, bool) {
        let mut classes = Vec::new();
        let mut protocols = Vec::new();
        let mut external = matches!(ty, Ty::External(_));
        let mut queue = vec![ty.clone()];
        let mut seen = HashSet::new();
        while let Some(t) = queue.pop() {
            if !seen.insert(t.clone()) {
                continue;
            }
            for (f, i) in self.parts(&t, file) {
                let decl = self.ty_decl(f, i);
                let context = if decl.kind == "extension" { None } else { decl.outer };
                for name in &decl.inherits {
                    match self.resolve_type(f, context, name) {
                        Ok(Some(Ty::Repo(m, q))) => {
                            let a = Ty::Repo(m, q);
                            match self.kind_of(&a).as_deref() {
                                Some("class") => {
                                    if !classes.contains(&a) {
                                        classes.push(a.clone());
                                    }
                                }
                                Some("protocol") => {
                                    if !protocols.contains(&a) {
                                        protocols.push(a.clone());
                                    }
                                }
                                _ => {}
                            }
                            queue.push(a);
                        }
                        _ => external = true,
                    }
                }
            }
        }
        (classes, protocols, external)
    }

    /// Functions of one type named `name` visible from `file` (owner declarations or
    /// extensions); whether a property has the name; whether an enum case, nested type or
    /// type alias has it.
    fn own_members(&self, ty: &Ty, name: &str, file: usize) -> (Vec<Fn>, bool, bool) {
        let mut functions = Vec::new();
        let mut property = false;
        let mut other = false;
        for (f, t) in self.parts(ty, file) {
            let decl = self.ty_decl(f, t);
            property |= decl.members.iter().any(|m| m == name);
            other |= decl.cases.iter().chain(&decl.nested).chain(&decl.aliases).any(|m| m == name);
            for (i, func) in self.files[f].model.functions.iter().enumerate() {
                if func.owner == Some(t) && func.local_of.is_none() && func.name == name && self.accessible(&func.visibility, f, file) {
                    functions.push((f, i));
                }
            }
        }
        (functions, property, other)
    }

    /// Member lookup: candidates by level (the type, its superclasses nearest first, its
    /// protocols). An enum case, nested type or alias with the name makes it no function
    /// call; so does a property, unless the call has argument labels (a function value is
    /// called without them).
    fn member_candidates(&self, ty: &Ty, name: &str, file: usize, labels: &[Option<String>]) -> Result<(Vec<Vec<Fn>>, bool), &'static str> {
        let labeled = labels.iter().any(Option::is_some);
        let (classes, protocols, external) = self.ancestors(ty, file);
        let own = 1 + classes.len();
        let mut levels = Vec::new();
        let mut blocked = false;
        for t in std::iter::once(ty.clone()).chain(classes).chain(protocols) {
            let (functions, property, other) = self.own_members(&t, name, file);
            blocked |= other || (property && !labeled);
            // A-SW-1: on a type outside the repository only an exact spelling
            let functions = if matches!(t, Ty::External(_)) { self.exact(functions, name, labels) } else { functions };
            levels.push(functions);
        }
        if blocked {
            return Err("not_a_function");
        }
        // a member of the superclass comes before the one of a protocol extension
        if levels[..own].iter().all(Vec::is_empty) && levels[own..].iter().any(|l| !l.is_empty()) && self.outside_class(ty, file) {
            return Err("inherited_or_external");
        }
        Ok((levels, external))
    }

    /// The type is a class with a superclass of a framework that is not in the repository.
    fn outside_class(&self, ty: &Ty, file: usize) -> bool {
        let (classes, _, _) = self.ancestors(ty, file);
        std::iter::once(ty.clone()).chain(classes).any(|t| {
            self.kind_of(&t).as_deref() == Some("class")
                && self.parts(&t, file).into_iter().map(|(f, i)| (f, self.ty_decl(f, i))).filter(|(_, d)| d.kind != "extension").any(|(f, d)| {
                    // the superclass is written first
                    d.inherits.first().is_some_and(|name| !STANDARD.contains(&name.as_str()) && crate::outside_names::listed("swift", name) && !matches!(self.resolve_type(f, d.outer, name), Ok(Some(Ty::Repo(..)))))
                })
        })
    }

    /// The candidate a call picks: the compatible functions of the first level that has
    /// any (exactly one); further up, the same full name only as what the chosen function
    /// overrides (`override`), a requirement it witnesses or a protocol extension member it
    /// shadows; anything else compatible makes the call ambiguous.
    fn pick(&self, levels: &[Vec<Fn>], labels: &[Option<String>], trailing: usize, want_static: Option<bool>) -> Result<Option<Fn>, &'static str> {
        let mut chosen: Option<Fn> = None;
        for level in levels {
            let matches: Vec<(Fn, Match)> = level
                .iter()
                .copied()
                .filter(|f| {
                    let func = self.function(*f);
                    want_static.is_none_or(|s| (func.is_static || func.is_class) == s)
                })
                .map(|f| (f, compatible(&self.function(f).params, labels, trailing)))
                .filter(|(_, m)| *m != Match::No)
                .collect();
            if matches.is_empty() {
                continue;
            }
            let compatible: Vec<Fn> = matches.iter().map(|(f, _)| *f).collect();
            let Some(c) = chosen else {
                if compatible.len() > 1 || matches[0].1 == Match::Maybe {
                    return Err("ambiguous");
                }
                chosen = Some(compatible[0]);
                continue;
            };
            let chosen_fn = self.function(c);
            for candidate in compatible {
                let other = self.function(candidate);
                let shadowed = other.full_name == chosen_fn.full_name
                    && (chosen_fn.is_override || other.requirement || self.in_protocol_extension(candidate));
                if !shadowed {
                    return Err("ambiguous");
                }
            }
        }
        Ok(chosen)
    }

    /// The candidates whose full name the call's labels spell exactly (no default skipped):
    /// for members of types outside the repository, which may declare overloads of their own.
    fn exact(&self, candidates: Vec<Fn>, name: &str, labels: &[Option<String>]) -> Vec<Fn> {
        let spelled: String = labels.iter().map(|l| format!("{}:", l.as_deref().unwrap_or("_"))).collect();
        let full = format!("{name}({spelled})");
        candidates.into_iter().filter(|f| self.function(*f).full_name == full).collect()
    }

    fn in_protocol_extension(&self, f: Fn) -> bool {
        let Some(owner) = self.function(f).owner else { return false };
        matches!(self.extension_of.get(&(f.0, owner)), Some(Some(ty)) if self.kind_of(ty).as_deref() == Some("protocol"))
    }

    /// Whether a call of `f` reaches exactly `f` at run time.
    fn static_dispatch(&self, f: Fn, through_super: bool) -> bool {
        let func = self.function(f);
        if func.kind == "init" || through_super {
            return func.has_body;
        }
        if !func.has_body || func.requirement {
            return false;
        }
        let Some(owner) = func.owner else { return true };
        let decl = self.ty_decl(f.0, owner);
        let objc = func.signature.contains("@objc") || func.signature.contains("dynamic ");
        match decl.kind.as_str() {
            "struct" | "enum" | "actor" => true,
            "class" => (func.is_static && !func.is_class) || func.is_final || decl.is_final || func.visibility == "private",
            "extension" => {
                let Some(Some(ty)) = self.extension_of.get(&(f.0, owner)) else { return !objc };
                match self.kind_of(ty).as_deref() {
                    // a protocol extension member that is also a requirement dispatches to
                    // the witness
                    Some("protocol") => !self.is_requirement(ty, &func.full_name, f.0),
                    _ => !objc,
                }
            }
            _ => false,
        }
    }

    fn is_requirement(&self, protocol: &Ty, full_name: &str, file: usize) -> bool {
        let (_, protocols, _) = self.ancestors(protocol, file);
        std::iter::once(protocol.clone()).chain(protocols).any(|p| {
            self.parts(&p, file).into_iter().any(|(f, t)| {
                self.files[f].model.functions.iter().any(|func| func.owner == Some(t) && func.requirement && func.full_name == full_name)
            })
        })
    }

    /// Initializers of a type for a call.
    fn initializer(&self, ty: &Ty, file: usize, labels: &[Option<String>], trailing: usize) -> Result<Fn, &'static str> {
        if let Ty::External(_) = ty {
            // A-SW-1: an initializer a repository extension adds to a type outside the
            // repository, when the labels spell its full name
            let (own, _, _) = self.own_members(ty, "init", file);
            return match self.pick(&[self.exact(own, "init", labels)], labels, trailing, None)? {
                Some(f) => Ok(f),
                None => Err("external"),
            };
        }
        let kind = self.kind_of(ty).unwrap_or_default();
        if kind == "protocol" {
            return Err("not_a_function");
        }
        let (own, _, _) = self.own_members(ty, "init", file);
        let (_, protocols, external) = self.ancestors(ty, file);
        let mut levels = vec![own];
        for p in protocols {
            let (fs, _, _) = self.own_members(&p, "init", file);
            levels.push(fs.into_iter().filter(|f| !self.function(*f).requirement).collect());
        }
        // the memberwise initializer of a struct is a candidate too; with the same labels as an
        // explicit one, the argument types decide
        let memberwise = match ty {
            Ty::Repo(..) if kind == "struct" => self.parts(ty, file).iter().any(|&(f, t)| {
                self.ty_decl(f, t).memberwise.as_ref().is_some_and(|params| compatible(params, labels, trailing) != Match::No)
            }),
            _ => false,
        };
        match self.pick(&levels, labels, trailing, None)? {
            Some(_) if memberwise => Err("ambiguous"),
            Some(f) => Ok(f),
            None if kind == "class" && (external || !self.ancestors(ty, file).0.is_empty()) => Err("inherited_initializer"),
            None => Err("implicit_initializer"),
        }
    }

    /// `x.m(…)` with `x` bound by `case .c(let x)` of a `switch` on the stored property
    /// `p` of the enclosing type: `p`'s declared type is a repository enum whose case `c` has a payload of a named type
    /// at that position; the member of that type (a repository type, or `Error` with its repository extensions) is
    /// the target when it dispatches statically.
    fn case_payload_call(&self, file: usize, owner: Option<usize>, name: &str, labels: &[Option<String>], trailing: usize, case: &Value) -> Result<(Fn, &'static str), &'static str> {
        let current = owner.and_then(|o| self.context_type(file, o)).ok_or("receiver_type")?;
        let subject = case["subject"].as_str().unwrap_or("");
        let (case_name, index) = (case["case"].as_str().unwrap_or(""), case["index"].as_u64().unwrap_or(u64::MAX) as usize);
        let plain = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
        let mut stored = Vec::new();
        for (f, t) in self.parts(&current, file) {
            for (n, ty) in &self.ty_decl(f, t).stored_types {
                if n == subject {
                    stored.push((f, t, ty.clone()));
                }
            }
        }
        let [(sf, st, sty)] = stored.as_slice() else { return Err("receiver_type") };
        if !plain(sty) {
            return Err("receiver_type");
        }
        let Some(subject_ty @ Ty::Repo(..)) = self.resolve_type(*sf, Some(*st), sty)? else { return Err("receiver_type") };
        let mut payloads = Vec::new();
        for (f, t) in self.parts(&subject_ty, file) {
            let d = self.ty_decl(f, t);
            if d.kind == "enum" {
                payloads.extend(d.case_payloads.iter().filter(|(c, _)| c == case_name).map(|(_, ts)| (f, t, ts.clone())));
            }
        }
        let [(ef, et, types)] = payloads.as_slice() else { return Err("receiver_type") };
        let Some(text) = types.get(index).filter(|t| plain(t)) else { return Err("receiver_type") };
        let payload = match self.resolve_type(*ef, Some(*et), text)? {
            Some(Ty::External(n)) if n == "Error" || n == "Swift.Error" => Ty::External(n),
            Some(ty @ Ty::Repo(..)) => ty,
            _ => return Err("receiver_type"),
        };
        let (levels, external) = self.member_candidates(&payload, name, file, labels)?;
        match self.pick(&levels, labels, trailing, Some(false))? {
            Some(f) if self.static_dispatch(f, false) => Ok((f, "swift_case_payload_v1")),
            Some(_) => Err("dynamic_dispatch"),
            None if external => Err("inherited_or_external"),
            None => Err("no_matching_overload"),
        }
    }

    fn resolve(&self, file: usize, site: &Value) -> Result<(Fn, &'static str), &'static str> {
        if self.files[file].module.is_none() {
            return Err("unknown_module");
        }
        let name = site["rawCallee"].as_str().unwrap_or("");
        let form = site["form"].as_str().unwrap_or("");
        let labels: Vec<Option<String>> = site["labels"].as_array().map(|a| a.iter().map(|l| l.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        let trailing = site["trailing"].as_u64().unwrap_or(0) as usize;
        let owner = site["owner"].as_u64().map(|o| o as usize);
        let static_context = site["staticContext"].as_bool().unwrap_or(false);
        if let Some(case) = site.get("caseReceiver").filter(|c| c.is_object()) {
            return self.case_payload_call(file, owner, name, &labels, trailing, case);
        }
        if site["local"].as_bool().unwrap_or(false) {
            return Err("local_binding");
        }
        let current = owner.and_then(|o| self.context_type(file, o));
        let edge = |f: Fn, resolver: &'static str, through_super: bool| -> Result<(Fn, &'static str), &'static str> {
            if self.static_dispatch(f, through_super) { Ok((f, resolver)) } else { Err("dynamic_dispatch") }
        };
        match form {
            // `f(_:)` names a function, it does not call it
            "reference" => Err("function_reference"),
            "value" => Err("receiver_type"),
            "init" => {
                let qualifier = site["qualifier"].as_str().unwrap_or("");
                match self.resolve_type(file, owner, qualifier)? {
                    Some(ty) => self.initializer(&ty, file, &labels, trailing).map(|f| (f, "swift_init_v1")),
                    None => Err("external"),
                }
            }
            "implicit" => Err("implicit_member"),
            "self" | "Self" => {
                let Some(ty) = current else { return Err("receiver_type") };
                if name == "init" {
                    return self.initializer(&ty, file, &labels, trailing).map(|f| (f, "swift_init_v1"));
                }
                let (levels, external) = self.member_candidates(&ty, name, file, &labels)?;
                let want_static = if form == "Self" { Some(true) } else { Some(static_context) };
                match self.pick(&levels, &labels, trailing, want_static)? {
                    Some(f) => {
                        // `Self.f` in a class is the dynamic Self
                        if form == "Self" && self.function(f).is_class && !self.function(f).is_final {
                            return Err("dynamic_dispatch");
                        }
                        edge(f, "swift_member_v1", false)
                    }
                    None if external => Err("inherited_or_external"),
                    None => Err("no_matching_overload"),
                }
            }
            "super" => {
                let Some(ty) = current else { return Err("receiver_type") };
                let (classes, _, _) = self.ancestors(&ty, file);
                let Some(superclass) = classes.first().cloned() else { return Err("inherited_or_external") };
                if name == "init" {
                    let (own, _, _) = self.own_members(&superclass, "init", file);
                    return match self.pick(&[own], &labels, trailing, None)? {
                        Some(f) => Ok((f, "swift_super_v1")),
                        None => Err("inherited_initializer"),
                    };
                }
                let (levels, external) = self.member_candidates(&superclass, name, file, &labels)?;
                match self.pick(&levels, &labels, trailing, Some(static_context))? {
                    Some(f) => edge(f, "swift_super_v1", true),
                    None if external => Err("inherited_or_external"),
                    None => Err("no_matching_overload"),
                }
            }
            "type" => {
                let qualifier = site["qualifier"].as_str().unwrap_or("");
                let ty = match self.resolve_type(file, owner, qualifier)? {
                    Some(t) => t,
                    None => return Err("receiver_type"),
                };
                // a member of the context with the qualifier's name (a property) hides the type
                if let Some(c) = &current {
                    let first = qualifier.split('.').next().unwrap_or("");
                    let (fs, property, _) = self.own_members(c, first, file);
                    if property || !fs.is_empty() {
                        return Err("receiver_type");
                    }
                }
                if self.is_nested_type(&ty, name) {
                    let nested = match &ty {
                        Ty::Repo(m, q) => Ty::Repo(*m, format!("{q}.{name}")),
                        Ty::External(q) => Ty::External(format!("{q}.{name}")),
                    };
                    return self.initializer(&nested, file, &labels, trailing).map(|f| (f, "swift_init_v1"));
                }
                if matches!(ty, Ty::External(_)) && self.extensions.get(&ty).is_none() {
                    return Err("external");
                }
                if name == "init" {
                    return self.initializer(&ty, file, &labels, trailing).map(|f| (f, "swift_init_v1"));
                }
                let (levels, external) = self.member_candidates(&ty, name, file, &labels)?;
                match self.pick(&levels, &labels, trailing, Some(true))? {
                    // `T.f(…)` on the type itself: a `class` member of exactly that class
                    Some(f) if self.function(f).is_class && self.function(f).has_body => Ok((f, "swift_static_v1")),
                    Some(f) => edge(f, "swift_static_v1", false),
                    None if external => Err("inherited_or_external"),
                    None => Err("no_matching_overload"),
                }
            }
            _ => {
                // unqualified: the enclosing types from the innermost (for an extension of a
                // nested type, the types around the extended one), then the top level
                let mut chain: Vec<Ty> = Vec::new();
                if let Some(o) = owner {
                    let Some(ty) = self.context_type(file, o) else { return Err("inherited_or_external") };
                    let mut t = Some(ty);
                    while let Some(ty) = t {
                        t = match &ty {
                            Ty::Repo(m, q) => q.rsplit_once('.').map(|(outer, _)| Ty::Repo(*m, outer.to_owned())),
                            Ty::External(q) => q.rsplit_once('.').map(|(outer, _)| Ty::External(outer.to_owned())),
                        };
                        chain.push(ty);
                    }
                }
                for (depth, ty) in chain.iter().enumerate() {
                    if self.is_nested_type(ty, name) {
                        let nested = match ty {
                            Ty::Repo(m, q) => Ty::Repo(*m, format!("{q}.{name}")),
                            Ty::External(q) => Ty::External(format!("{q}.{name}")),
                        };
                        return self.initializer(&nested, file, &labels, trailing).map(|f| (f, "swift_init_v1"));
                    }
                    let (levels, external) = self.member_candidates(ty, name, file, &labels)?;
                    if levels.iter().any(|l| !l.is_empty()) {
                        let want_static = if depth == 0 { Some(static_context) } else { Some(true) };
                        return match self.pick(&levels, &labels, trailing, want_static)? {
                            Some(f) => edge(f, "swift_member_v1", false),
                            None => Err("no_matching_overload"),
                        };
                    }
                    if external {
                        // A-SW-1: an ancestor outside the repository does not declare a member
                        // named like a repository type the lookup reaches
                        return match self.lookup_type_name(file, owner, name)? {
                            Some(ty @ Ty::Repo(..)) => self.initializer(&ty, file, &labels, trailing).map(|f| (f, "swift_init_v1")),
                            Some(ty @ Ty::External(_)) if self.extensions.contains_key(&ty) => {
                                self.initializer(&ty, file, &labels, trailing).map(|f| (f, "swift_init_v1"))
                            }
                            _ => self.free_function_under_external(&chain[depth + 1..], file, owner, name, &labels, trailing),
                        };
                    }
                }
                self.top_level(file, owner, name, &labels, trailing)
            }
        }
    }

    /// the type owning initializer `f` conforms (declaration or extensions) to the
    /// `ExpressibleBy…Literal` protocol of a literal of kind `kind`.
    fn literal_conformance(&self, f: Fn, kind: &str, file: usize) -> bool {
        let protocols: &[&str] = match kind {
            "string" => &["ExpressibleByStringLiteral", "ExpressibleByStringInterpolation", "ExpressibleByUnicodeScalarLiteral", "ExpressibleByExtendedGraphemeClusterLiteral"],
            "integer" => &["ExpressibleByIntegerLiteral"],
            "float" => &["ExpressibleByFloatLiteral"],
            "boolean" => &["ExpressibleByBooleanLiteral"],
            "array" => &["ExpressibleByArrayLiteral"],
            "dictionary" => &["ExpressibleByDictionaryLiteral"],
            "nil" => &["ExpressibleByNilLiteral"],
            _ => return false,
        };
        let Some(owner) = self.function(f).owner else { return false };
        let Some(module) = self.files[f.0].module else { return false };
        let ty = Ty::Repo(module, self.ty_decl(f.0, owner).name.clone());
        self.parts(&ty, file).iter().any(|&(df, t)| self.ty_decl(df, t).inherits.iter().any(|i| protocols.contains(&i.as_str())))
    }

    /// The type a function belongs to (its declaration, or the type its extension extends).
    fn owner_ty(&self, f: Fn) -> Option<Ty> {
        let owner = self.function(f).owner?;
        let decl = self.ty_decl(f.0, owner);
        if decl.kind == "extension" {
            return self.extension_of.get(&(f.0, owner)).cloned().flatten();
        }
        Some(Ty::Repo(self.files[f.0].module?, decl.name.clone()))
    }

    /// The external types (names as written) a type and its repository ancestors inherit or conform to.
    fn external_conformances(&self, ty: &Ty, file: usize) -> Vec<String> {
        let (classes, protocols, _) = self.ancestors(ty, file);
        let mut out = Vec::new();
        for t in std::iter::once(ty.clone()).chain(classes).chain(protocols) {
            for (f, i) in self.parts(&t, file) {
                let decl = self.ty_decl(f, i);
                let context = if decl.kind == "extension" { None } else { decl.outer };
                for name in &decl.inherits {
                    if !matches!(self.resolve_type(f, context, name), Ok(Some(Ty::Repo(..)))) {
                        out.push(name.rsplit('.').next().unwrap_or(name).to_owned());
                    }
                }
            }
        }
        out
    }

    /// an edge the external API can take over (A-SW-1 does not hold for overloads by type).
    fn external_overload(&self, f: Fn, resolver: &str, site: &Value, file: usize) -> Option<&'static str> {
        let function = self.function(f);
        let owner = self.owner_ty(f);
        // a member or initializer a repository extension adds to an external type
        if matches!(owner, Some(Ty::External(_))) {
            // `Swift.Error` declares no method (Foundation adds the property
            // `localizedDescription` only): a method a repository extension adds to it has no external homonym
            let error = matches!(&owner, Some(Ty::External(n)) if n == "Error" || n == "Swift.Error");
            if !(error && function.kind == "func" && function.name != "localizedDescription") {
                return Some("external_type_extension");
            }
        }
        // XCTest's name space
        if resolver == "swift_function_v1" && function.name.starts_with("XCT") && self.files[file].model.imports.iter().any(|i| i.module == "XCTest") {
            return Some("system_overload");
        }
        let owner = owner?;
        let conformances = self.external_conformances(&owner, file);
        // unlabeled initializers that stdlib protocol extensions provide
        let labels = site["labels"].as_array().cloned().unwrap_or_default();
        if resolver == "swift_init_v1" && !labels.is_empty() && labels.iter().all(|l| l.is_null())
            && conformances.iter().any(|c| INIT_PROVIDING_PROTOCOLS.contains(&c.as_str()))
        {
            return Some("external_overload");
        }
        // a requirement of an external protocol implemented in a protocol extension
        if self.kind_of(&owner).as_deref() == Some("protocol")
            && EXTERNAL_REQUIREMENTS.iter().any(|(p, names)| conformances.iter().any(|c| c == p) && names.contains(&function.name.as_str()))
        {
            return Some("dynamic_dispatch");
        }
        None
    }

    fn is_nested_type(&self, ty: &Ty, name: &str) -> bool {
        match ty {
            Ty::Repo(m, q) => self.decls.contains_key(&(*m, format!("{q}.{name}"))),
            Ty::External(_) => false,
        }
    }

    /// A-SW-1 for the free functions of the module: inside a type with an ancestor outside the
    /// repository, when no outer type has a member of that name, the module-level function the lookup reaches is the
    /// target if the call's labels spell its full name exactly (the external ancestor does not declare that full name).
    fn free_function_under_external(&self, outer: &[Ty], file: usize, owner: Option<usize>, name: &str, labels: &[Option<String>], trailing: usize) -> Result<(Fn, &'static str), &'static str> {
        for ty in outer {
            let (levels, external) = self.member_candidates(ty, name, file, labels).map_err(|_| "inherited_or_external")?;
            if external || levels.iter().any(|l| !l.is_empty()) {
                return Err("inherited_or_external");
            }
        }
        match self.top_level(file, owner, name, labels, trailing) {
            Ok((f, "swift_function_v1")) if !self.exact(vec![f], name, labels).is_empty() => Ok((f, "swift_function_v1")),
            _ => Err("inherited_or_external"),
        }
    }

    /// the supertypes written in the declaration of a repository type or in an
    /// extension of one that resolve to a single repository declaration: (source declaration, target declaration,
    /// edge). A class gives Extends, a protocol Implements; other kinds, external, ambiguous or unknown names nothing.
    fn supertype_edges(&self) -> Vec<((usize, usize), (usize, usize), EdgeType)> {
        // copies of one file (same file name and same type declarations, e.g. a directory
        // symlinked into each plugin, `Plugins/P/Common -> ../Common`, read once per path) are one declaration: an
        // edge toward a type reaches every copy of it
        let key = |f: usize| {
            let file = &self.files[f];
            let types: Vec<(&str, &str, &Vec<String>)> = file.model.types.iter().map(|d| (d.name.as_str(), &*d.kind, &d.inherits)).collect();
            (file.path.rsplit('/').next().unwrap_or(&file.path).to_owned(), format!("{types:?}"))
        };
        let keys: Vec<_> = (0..self.files.len()).map(key).collect();
        let copies = |(tf, tt): (usize, usize)| -> Vec<(usize, usize)> {
            (0..self.files.len()).filter(|&f| keys[f] == keys[tf]).map(|f| (f, tt)).collect()
        };
        let mut out = Vec::new();
        for (f, file) in self.files.iter().enumerate() {
            if file.module.is_none() {
                continue;
            }
            for (t, decl) in file.model.types.iter().enumerate() {
                let source = if decl.kind == "extension" {
                    match self.extension_of.get(&(f, t)) {
                        Some(Some(Ty::Repo(m, q))) => match self.decls.get(&(*m, q.clone())).map(Vec::as_slice) {
                            Some([only]) => *only,
                            _ => continue,
                        },
                        _ => continue,
                    }
                } else {
                    (f, t)
                };
                let context = if decl.kind == "extension" { None } else { decl.outer };
                for name in &decl.inherits {
                    let Ok(Some(Ty::Repo(m, q))) = self.resolve_type(f, context, name) else { continue };
                    let Some([target]) = self.decls.get(&(m, q)).map(Vec::as_slice) else { continue };
                    if *target == source {
                        continue;
                    }
                    let edge = match self.ty_decl(target.0, target.1).kind.as_str() {
                        "class" => EdgeType::Extends,
                        "protocol" => EdgeType::Implements,
                        _ => continue,
                    };
                    for copy in copies(*target) {
                        if copy != source && !out.contains(&(source, copy, edge)) {
                            out.push((source, copy, edge));
                        }
                    }
                }
            }
        }
        out
    }

    /// Top-level functions of the module and of the imported repository modules (the
    /// module's own shadow the imported ones), or the initializer of a type of that name.
    fn top_level(&self, file: usize, owner: Option<usize>, name: &str, labels: &[Option<String>], trailing: usize) -> Result<(Fn, &'static str), &'static str> {
        let mut levels: Vec<Vec<Fn>> = Vec::new();
        for (i, (m, _)) in self.visible_modules(file).into_iter().enumerate() {
            if i == 0 && self.top_globals.contains(&(m, name.to_owned())) {
                return Err("not_a_function");
            }
            let level: Vec<Fn> = self
                .top_functions
                .get(&(m, name.to_owned()))
                .into_iter()
                .flatten()
                .copied()
                .filter(|&(f, i)| self.accessible(&self.files[f].model.functions[i].visibility, f, file))
                .collect();
            levels.push(level);
        }
        if levels.iter().any(|l| !l.is_empty()) {
            // the first module that has any is the one the lookup reaches
            let level = levels.into_iter().find(|l| !l.is_empty()).unwrap();
            return match self.pick(&[level], labels, trailing, None)? {
                Some(f) => Ok((f, "swift_function_v1")),
                None => Err("no_matching_overload"),
            };
        }
        match self.lookup_type_name(file, owner, name)? {
            Some(ty @ Ty::Repo(..)) => self.initializer(&ty, file, labels, trailing).map(|f| (f, "swift_init_v1")),
            Some(ty @ Ty::External(_)) if self.extensions.contains_key(&ty) => {
                self.initializer(&ty, file, labels, trailing).map(|f| (f, "swift_init_v1"))
            }
            _ => Err("external"),
        }
    }
}

pub fn resolve(graph: &mut CodeGraph) {
    let mut files: Vec<File> = Vec::new();
    let mut by_path: HashMap<String, usize> = HashMap::new();
    let mut functions: Vec<(String, usize, NodeId)> = Vec::new();
    let mut type_nodes: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut callers: Vec<NodeId> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        if node.properties.get_string("language") != Some("swift") {
            continue;
        }
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        if node.node_type == NodeType::CodeFile {
            if let Some(m) = node.properties.get_string("swift_model").and_then(|s| serde_json::from_str::<Model>(s).ok()) {
                by_path.insert(path.clone(), files.len());
                files.push(File { path: path.clone(), model: m, functions: HashMap::new(), module: None });
            }
        }
        if matches!(node.node_type, NodeType::Class | NodeType::Interface) {
            if let Some(i) = node.properties.get_int("swift_type") {
                type_nodes.insert((path.clone(), i as usize), id);
            }
        }
        if node.node_type == NodeType::Function {
            if let Some(i) = node.properties.get_int("swift_function") {
                functions.push((path, i as usize, id));
            }
        }
        if node.properties.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if files.is_empty() {
        return;
    }
    for (path, i, id) in functions {
        if let Some(&f) = by_path.get(&path) {
            files[f].functions.insert(i, id);
        }
    }
    let modules = assign_modules(&mut files);
    let mut module_by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, m) in modules.iter().enumerate() {
        module_by_name.entry(m.name.clone()).or_default().push(i);
    }
    let mut decls: HashMap<(usize, String), Vec<(usize, usize)>> = HashMap::new();
    for (f, file) in files.iter().enumerate() {
        let Some(m) = file.module else { continue };
        for (t, decl) in file.model.types.iter().enumerate() {
            if decl.kind != "extension" {
                decls.entry((m, decl.name.clone())).or_default().push((f, t));
            }
        }
    }
    let mut top_functions: HashMap<(usize, String), Vec<Fn>> = HashMap::new();
    let mut top_globals = HashSet::new();
    let mut aliases = HashMap::new();
    for (f, file) in files.iter().enumerate() {
        let Some(m) = file.module else { continue };
        for (i, func) in file.model.functions.iter().enumerate() {
            if func.owner.is_none() && func.local_of.is_none() {
                top_functions.entry((m, func.name.clone())).or_default().push((f, i));
            }
        }
        for g in &file.model.globals {
            top_globals.insert((m, g.clone()));
        }
        for (name, target) in &file.model.typealiases {
            aliases.entry((m, name.clone())).or_insert_with(Vec::new).push(target.clone());
        }
    }
    let mut index = Index {
        files,
        top_functions,
        top_globals,
        aliases,
        modules,
        module_by_name,
        decls,
        extension_of: HashMap::new(),
        extensions: HashMap::new(),
    };
    let mut extension_of = HashMap::new();
    let mut extensions: HashMap<Ty, Vec<(usize, usize)>> = HashMap::new();
    for (f, file) in index.files.iter().enumerate() {
        if file.module.is_none() {
            continue;
        }
        for (t, decl) in file.model.types.iter().enumerate() {
            if decl.kind == "extension" {
                let ty = index.resolve_type(f, None, &decl.name).ok().flatten();
                if let Some(ty) = &ty {
                    extensions.entry(ty.clone()).or_default().push((f, t));
                }
                extension_of.insert((f, t), ty);
            }
        }
    }
    index.extension_of = extension_of;
    index.extensions = extensions;

    // idempotent (an edge of the same kind already there is kept)
    for (source, target, edge) in index.supertype_edges() {
        let node = |(f, t): (usize, usize)| type_nodes.get(&(index.files[f].path.clone(), t)).copied();
        let (Some(s), Some(t)) = (node(source), node(target)) else { continue };
        if graph.get_edges_between(s, t).unwrap_or_default().into_iter().any(|e| graph.get_edge(e).is_ok_and(|e| e.edge_type == edge)) {
            continue;
        }
        let _ = graph.add_edge(s, t, edge, PropertyMap::new().with("resolver", "swift_supertype_v1").with("resolved_by", "swift_supertype"));
    }

    // Swift: every attribute use
    // (`annotation_uses`: property wrappers, result builders, global actors of the repository; `@objc`-like attributes
    // stay external) is resolved as a type from the declaration's context: `References` owner → the repository type
    // (`swift_attribute_v1`). Recomputed on every pass.
    {
        const RESOLVER: &str = "swift_attribute_v1";
        let stale: Vec<_> = graph
            .iter_edges()
            .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER))
            .map(|(id, _)| id)
            .collect();
        for id in stale {
            let _ = graph.delete_edge(id);
        }
        let owners: Vec<(NodeId, usize, Option<usize>, String)> = graph
            .iter_nodes()
            .filter(|(_, n)| n.properties.get_string("language") == Some("swift"))
            .filter_map(|(id, n)| {
                let f = *by_path.get(n.properties.get_string("path")?)?;
                let raw = n.properties.get_string("annotation_uses")?.to_owned();
                let context = if let Some(t) = n.properties.get_int("swift_type") {
                    index.files[f].model.types.get(t as usize).and_then(|d| d.outer)
                } else {
                    let i = n.properties.get_int("swift_function")? as usize;
                    index.files[f].model.functions.get(i).and_then(|func| func.owner)
                };
                Some((id, f, context, raw))
            })
            .collect();
        let mut edges: std::collections::BTreeMap<(NodeId, NodeId), (String, std::collections::BTreeSet<String>)> = Default::default();
        for (owner, f, context, raw) in owners {
            if index.files[f].module.is_none() {
                continue;
            }
            for u in serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default() {
                let (Some(text), Some(element)) = (u["annotation"].as_str(), u["element"].as_str()) else { continue };
                let text = text.trim().trim_start_matches('@');
                let name: String = text[..text.find(['(', '<']).unwrap_or(text.len())].chars().filter(|c| !c.is_whitespace()).collect();
                if name.is_empty() {
                    continue;
                }
                let Ok(Some(Ty::Repo(m, q))) = index.resolve_type(f, context, &name) else { continue };
                let Some([(tf, tt)]) = index.decls.get(&(m, q)).map(Vec::as_slice) else { continue };
                let Some(&target) = type_nodes.get(&(index.files[*tf].path.clone(), *tt)) else { continue };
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

    callers.sort();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let Some(&file) = node.properties.get_string("path").and_then(|p| by_path.get(p)) else { continue };
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("swift_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let outcome = index.resolve(file, &site).and_then(|(f, resolver)| index.files[f.0].functions.get(&f.1).map(|id| (*id, resolver, f)).ok_or("external"));
            // a free function with unlabeled parameters (the shape of a C import) calling its own
            // full name from its body, where a module re-exporting the C library is imported: the C function of that
            // full name is an overload the argument types choose (Swift shadows an import only with the same signature)
            let outcome = outcome.and_then(|(id, resolver, f)| {
                let function = index.function(f);
                let c_module = index.files[file].model.imports.iter().any(|i| C_MODULES.contains(&i.module.as_str()));
                if id == caller && resolver == "swift_function_v1" && c_module && !function.params.is_empty() && function.params.iter().all(|p| p.label.is_none()) {
                    Err("system_overload")
                } else if let Some(reason) = index.external_overload(f, resolver, &site, file) {
                    Err(reason)
                } else if !function.conditions.is_empty() && {
                    // a declaration of a `#if` region is the target only in a site whose
                    // conditions include the declaration's
                    let at: Vec<&str> = site["conditions"].as_array().map(|a| a.iter().filter_map(|c| c.as_str()).collect()).unwrap_or_default();
                    !function.conditions.iter().all(|c| at.contains(&c.as_str()))
                } {
                    Err("conditional_declaration")
                } else if resolver == "swift_init_v1" && site["literal"].as_str().is_some_and(|k| index.literal_conformance(f, k, file)) {
                    // `T(<literal>)` of a type expressible by that literal is the coercion
                    // `<literal> as T` (SE-0213): the literal initializer, not the explicit one
                    Err("literal_initializer")
                } else {
                    Ok((id, resolver))
                }
            });
            let (callee, resolver) = match outcome {
                Ok(found) => found,
                Err(reason) => {
                    site["reason"] = reason.into();
                    remaining.push(site);
                    continue;
                }
            };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", resolver)
                .with("resolved_by", resolver.trim_end_matches("_v1"))
                .with("is_direct", "true")
                .with("call_site_callee", site["rawCallee"].as_str().unwrap_or("").to_owned())
                .with("call_site_kind", site["form"].as_str().unwrap_or("").to_owned())
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            if let Some(q) = site["qualifier"].as_str() {
                props = props.with("call_site_qualifier", q.to_owned());
            }
            for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            let _ = graph.add_edge(caller, callee, EdgeType::Calls, props);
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
        let mut props = node.properties.clone();
        if remaining.is_empty() {
            props = props.with("unresolved_call_sites", "[]".to_owned()).with("unresolved_calls", Vec::<String>::new());
        } else {
            props = props.with("unresolved_calls", names).with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        }
        let _ = graph.update_node_properties(caller, props);
    }
}

/// SwiftPM targets: each package directory (the one of `Package.swift`) defines its targets;
/// the manifest variants must agree. A file belongs to the target whose directory contains
/// it, outside its excludes (and within its sources), unless a nested package claims it.
fn assign_modules(files: &mut [File]) -> Vec<Module> {
    let mut packages: HashMap<String, Vec<Vec<Target>>> = HashMap::new();
    for file in files.iter() {
        if let Some(t) = &file.model.targets {
            packages.entry(dir(&file.path).to_owned()).or_default().push(t.clone());
        }
    }
    let package_dirs: Vec<String> = packages.keys().cloned().collect();
    let mut modules = Vec::new();
    let mut claims: HashMap<usize, Vec<usize>> = HashMap::new();
    for (pkg, variants) in &packages {
        let key = |ts: &Vec<Target>| {
            let mut v: Vec<(String, String, Option<String>, Vec<String>, Option<Vec<String>>)> =
                ts.iter().map(|t| (t.name.clone(), t.kind.clone(), t.path.clone(), t.exclude.clone(), t.sources.clone())).collect();
            v.sort();
            v
        };
        if variants.iter().any(|v| key(v) != key(&variants[0])) {
            continue;
        }
        for t in &variants[0] {
            // package plugins (`.plugin(…)`, default directory `Plugins/<name>`) are modules too
            if !matches!(t.kind.as_str(), "target" | "testTarget" | "executableTarget" | "macro" | "plugin") {
                continue;
            }
            let base = match &t.path {
                Some(p) => join(pkg, p),
                None => {
                    let roots: Vec<&str> = match t.kind.as_str() {
                        "testTarget" => vec!["Tests"],
                        "plugin" => vec!["Plugins"],
                        _ => PREDEFINED.to_vec(),
                    };
                    match roots.iter().map(|r| join(pkg, &format!("{r}/{}", t.name))).find(|d| files.iter().any(|f| under(&f.path, d))) {
                        Some(d) => d,
                        None => continue,
                    }
                }
            };
            let module = modules.len();
            modules.push(Module { name: t.name.clone(), package: pkg.clone() });
            for (i, f) in files.iter().enumerate() {
                if f.model.targets.is_some() || !under(&f.path, &base) {
                    continue;
                }
                if t.exclude.iter().any(|e| under(&f.path, &join(&base, e))) {
                    continue;
                }
                if let Some(sources) = &t.sources {
                    if !sources.iter().any(|s| under(&f.path, &join(&base, s))) {
                        continue;
                    }
                }
                // a nested package owns its directory
                if package_dirs.iter().any(|p| p != pkg && under(p, pkg) && under(&f.path, p)) {
                    continue;
                }
                claims.entry(i).or_default().push(module);
            }
        }
    }
    for (i, ms) in claims {
        if ms.len() == 1 {
            files[i].module = Some(ms[0]);
        }
    }
    modules
}


/// Protocols and basic types of the standard library: no member of theirs has the name of a type or of a method of an
/// application, but for these.
pub(crate) const STANDARD: &[&str] = &["Codable", "Encodable", "Decodable", "Equatable", "Hashable", "Comparable", "Error", "CaseIterable", "Sendable", "Identifiable", "RawRepresentable",
    "CustomStringConvertible", "CustomDebugStringConvertible", "AnyObject", "Any", "String", "Int", "Int8", "Int16", "Int32", "Int64", "UInt", "UInt8", "UInt16", "UInt32", "UInt64",
    "Double", "Float", "Character", "ExpressibleByStringLiteral", "ExpressibleByIntegerLiteral", "ExpressibleByArrayLiteral", "ExpressibleByDictionaryLiteral",
    "ExpressibleByFloatLiteral", "ExpressibleByBooleanLiteral", "ExpressibleByNilLiteral", "ExpressibleByStringInterpolation", "CodingKey", "OptionSet", "@unchecked Sendable"];

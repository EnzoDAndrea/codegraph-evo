// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Objective-C message sends,
//! dot accesses and C calls across files. The facts of every file (`objc_model` of the
//! CodeFile nodes) give containers, methods, properties, instance variables and functions;
//! a site left `objc_scope` by the parser is typed from the declarations of the repository
//! (class aliases of `#define A B` merged) and dispatched as Objective-C does: `super` and
//! class names statically, other receivers only when no repository subclass overrides the
//! selector. Rules mirror
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_objc::model::{Caller, Model, Recv, Site, TypeRef};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};

/// An implementation of a selector: a method definition (file index, method start) or an
/// accessor synthesized for a property of the class.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Impl {
    Method(usize, usize),
    Synthesized,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Res {
    Edge(Impl, &'static str),
    Unresolved(&'static str),
}

type Side = &'static str;

pub(crate) struct Resolver {
    files: Vec<(String, Model)>,
    alias: HashMap<String, String>,
    superclass: HashMap<String, String>,
    subclasses: HashMap<String, BTreeSet<String>>,
    impls: HashMap<(String, Side, String), Vec<Impl>>,
    /// class -> property name -> declarations (getter, setter, type); alternative
    /// preprocessor branches may declare it more than once
    props: HashMap<String, HashMap<String, Vec<(String, Option<String>, TypeRef)>>>,
    /// class -> ivar name -> types (declared ivars and ivars of synthesized properties)
    ivars: HashMap<String, HashMap<String, Vec<TypeRef>>>,
    /// (class, side, selector) -> declared return type of the repository's declarations
    returns: HashMap<(String, Side, String), Vec<TypeRef>>,
    globals: HashSet<String>,
    macros: HashSet<String>,
    /// object-like macros that are not class aliases (expand to expressions)
    defines: HashSet<String>,
    /// repository typedefs naming object types: name -> (class, the typedef is a pointer)
    typedefs: HashMap<String, (String, bool)>,
    functions: HashMap<String, Vec<(usize, usize, bool)>>,
    /// message site (file, start) -> receiver class of its result, filled lazily
    msg_cache: std::cell::RefCell<HashMap<(usize, usize), Option<String>>>,
}

fn side(kind: &str) -> Side {
    if kind == "+" {
        "+"
    } else {
        "-"
    }
}

/// alloc/new/init method families (clang's related result type).
fn related_family(sel: &str) -> bool {
    let head = sel.split(':').next().unwrap_or("").trim_start_matches('_');
    ["alloc", "new", "init"].iter().any(|fam| {
        head == *fam || (head.starts_with(fam) && head[fam.len()..].chars().next().is_some_and(|c| c.is_ascii_uppercase()))
    })
}

impl Resolver {
    pub(crate) fn new(mut files: Vec<(String, Model)>) -> Resolver {
        files.sort_by(|a, b| a.0.cmp(&b.0));
        // class aliases: union-find, representative = smallest name
        let mut parent: HashMap<String, String> = HashMap::new();
        fn find(p: &HashMap<String, String>, x: &str) -> String {
            let mut x = x.to_string();
            while let Some(n) = p.get(&x) {
                if *n == x {
                    break;
                }
                x = n.clone();
            }
            x
        }
        for (_, m) in &files {
            for (a, b) in &m.aliases {
                let (ra, rb) = (find(&parent, a), find(&parent, b));
                if ra != rb {
                    let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
                    parent.insert(hi, lo);
                }
            }
        }
        let names: Vec<String> = parent.keys().cloned().collect();
        let alias: HashMap<String, String> = names.into_iter().map(|n| (n.clone(), find(&parent, &n))).collect();
        let canon = |n: &str| alias.get(n).cloned().unwrap_or_else(|| n.to_string());

        let mut superclass = HashMap::new();
        let mut implemented = HashSet::new();
        let mut impls: HashMap<(String, Side, String), Vec<Impl>> = HashMap::new();
        let mut props: HashMap<String, HashMap<String, Vec<(String, Option<String>, TypeRef)>>> = HashMap::new();
        let mut ivars: HashMap<String, HashMap<String, Vec<TypeRef>>> = HashMap::new();
        let mut returns: HashMap<(String, Side, String), Vec<TypeRef>> = HashMap::new();
        let mut globals = HashSet::new();
        let mut macros = HashSet::new();
        let mut defines = HashSet::new();
        let mut typedefs = HashMap::new();
        let mut functions: HashMap<String, Vec<(usize, usize, bool)>> = HashMap::new();
        let mut dynamic = HashSet::new();
        let mut explicit_class_impl = HashSet::new();
        for (f, (_, m)) in files.iter().enumerate() {
            for c in &m.containers {
                let cls = canon(&c.name);
                if c.kind == "interface" {
                    if let Some(s) = &c.superclass {
                        superclass.insert(cls.clone(), canon(s));
                    }
                }
                if c.kind == "implementation" {
                    implemented.insert(cls.clone());
                }
            }
            for x in &m.methods {
                let c = &m.containers[x.container];
                if c.kind == "protocol" {
                    continue;
                }
                let cls = canon(&c.name);
                let key = (cls.clone(), side(&x.kind), x.selector.clone());
                returns.entry(key.clone()).or_default().push(x.returns.clone());
                if x.definition {
                    impls.entry(key).or_default().push(Impl::Method(f, x.start));
                    if c.kind == "implementation" {
                        explicit_class_impl.insert((cls, side(&x.kind), x.selector.clone()));
                    }
                }
            }
            for i in &m.impls {
                let cls = canon(&m.containers[i.container].name);
                if i.kind == "dynamic" {
                    dynamic.insert((cls.clone(), i.name.clone()));
                } else if let Some(iv) = &i.ivar {
                    // @synthesize p = ivar: the ivar gets the property's type below
                    let _ = iv;
                }
            }
            for iv in &m.ivars {
                let cls = canon(&m.containers[iv.container].name);
                ivars.entry(cls).or_default().entry(iv.name.clone()).or_default().push(iv.ty.clone());
            }
            for g in &m.globals {
                globals.insert(g.name.clone());
            }
            for mac in &m.macros {
                macros.insert(mac.clone());
            }
            for t in &m.typedefs {
                typedefs.entry(t.name.clone()).or_insert((t.class.clone(), t.pointer));
            }
            for d in &m.defines {
                if !m.aliases.iter().any(|(a, _)| a == d) {
                    defines.insert(d.clone());
                }
            }
            for x in &m.functions {
                functions.entry(x.name.clone()).or_default().push((f, x.start, x.is_static));
            }
        }
        // properties: declarations, synthesized accessors and their instance variables
        for (_, m) in &files {
            for p in &m.properties {
                let c = &m.containers[p.container];
                if c.kind == "protocol" {
                    continue;
                }
                let cls = canon(&c.name);
                props.entry(cls.clone()).or_default().entry(p.name.clone()).or_default().push((p.getter.clone(), p.setter.clone(), p.ty.clone()));
                let class_or_extension = matches!(c.kind.as_str(), "interface" | "extension");
                if class_or_extension && !p.class_property && implemented.contains(&cls) && !dynamic.contains(&(cls.clone(), p.name.clone())) {
                    let mut sels = vec![p.getter.clone()];
                    sels.extend(p.setter.clone());
                    for sel in sels {
                        if !explicit_class_impl.contains(&(cls.clone(), "-", sel.clone())) {
                            let e = impls.entry((cls.clone(), "-", sel)).or_default();
                            if !e.contains(&Impl::Synthesized) {
                                e.push(Impl::Synthesized);
                            }
                        }
                    }
                    // the synthesized instance variable (_name, or @synthesize name = ivar)
                    let ivar = m
                        .impls
                        .iter()
                        .find(|i| i.kind == "synthesize" && i.name == p.name)
                        .map(|i| i.ivar.clone().unwrap_or_else(|| p.name.clone()))
                        .unwrap_or_else(|| format!("_{}", p.name));
                    ivars.entry(cls.clone()).or_default().entry(ivar).or_default().push(p.ty.clone());
                }
            }
        }
        // @synthesize in another file than the property: also give that ivar the type
        for (_, m) in &files {
            for i in &m.impls {
                if i.kind != "synthesize" {
                    continue;
                }
                let cls = canon(&m.containers[i.container].name);
                if let Some(decls) = props.get(&cls).and_then(|p| p.get(&i.name)).cloned() {
                    let ivar = i.ivar.clone().unwrap_or_else(|| i.name.clone());
                    let e = ivars.entry(cls).or_default().entry(ivar).or_default();
                    for (_, _, ty) in decls {
                        if !e.contains(&ty) {
                            e.push(ty);
                        }
                    }
                }
            }
        }
        let mut subclasses: HashMap<String, BTreeSet<String>> = HashMap::new();
        for (c, s) in &superclass {
            subclasses.entry(s.clone()).or_default().insert(c.clone());
        }
        Resolver {
            files,
            alias,
            superclass,
            subclasses,
            impls,
            props,
            ivars,
            returns,
            globals,
            macros,
            defines,
            typedefs,
            functions,
            msg_cache: Default::default(),
        }
    }

    /// (source container, target container, edge) for the superclass of an
    /// interface (Extends toward the class's single `@interface` in the repository, class aliases merged) and for the
    /// protocols adopted by an interface, category, extension or protocol (Implements toward the single `@protocol`
    /// of that name). External, ambiguous (declared more than once) or unknown names give no edge.
    /// Copies of one header (same file name and same declarations, e.g. the SwiftPM `include/` symlinks of
    /// SDWebImage) are one declaration: the edge goes to each copy.
    pub(crate) fn supertype_edges(&self) -> Vec<((usize, usize), (usize, usize), EdgeType)> {
        // a header and its copies: (file name, containers) -> copy group
        let mut groups: Vec<(&str, &Vec<codegraph_objc::model::Container>)> = Vec::new();
        let mut group_of: Vec<usize> = Vec::with_capacity(self.files.len());
        for (path, m) in &self.files {
            let name = path.rsplit('/').next().unwrap_or(path);
            let g = match groups.iter().position(|(n, cs)| *n == name && **cs == m.containers) {
                Some(g) => g,
                None => {
                    groups.push((name, &m.containers));
                    groups.len() - 1
                }
            };
            group_of.push(g);
        }
        // name -> one entry per distinct declaration: ((copy group, container index), copies)
        type Decls = HashMap<String, Vec<((usize, usize), Vec<(usize, usize)>)>>;
        let add = |map: &mut Decls, name: String, f: usize, i: usize| {
            let entry = map.entry(name).or_default();
            match entry.iter_mut().find(|(key, _)| *key == (group_of[f], i)) {
                Some((_, copies)) => copies.push((f, i)),
                None => entry.push(((group_of[f], i), vec![(f, i)])),
            }
        };
        let mut interfaces: Decls = HashMap::new();
        let mut protocols: Decls = HashMap::new();
        for (f, (_, m)) in self.files.iter().enumerate() {
            for (i, c) in m.containers.iter().enumerate() {
                match c.kind.as_str() {
                    "interface" => add(&mut interfaces, self.canon(&c.name), f, i),
                    "protocol" => add(&mut protocols, c.name.clone(), f, i),
                    _ => {}
                }
            }
        }
        let unique = |map: &Decls, name: &str| -> Vec<(usize, usize)> {
            match map.get(name).map(Vec::as_slice) {
                Some([(_, copies)]) => copies.clone(),
                _ => Vec::new(),
            }
        };
        let mut out = Vec::new();
        for (f, (_, m)) in self.files.iter().enumerate() {
            for (i, c) in m.containers.iter().enumerate() {
                if !matches!(c.kind.as_str(), "interface" | "category_interface" | "extension" | "protocol") {
                    continue;
                }
                if c.kind == "interface" {
                    if let Some(sup) = &c.superclass {
                        for target in unique(&interfaces, &self.canon(sup)) {
                            if target != (f, i) {
                                out.push(((f, i), target, EdgeType::Extends));
                            }
                        }
                    }
                }
                for p in &c.protocols {
                    for target in unique(&protocols, p) {
                        if target != (f, i) {
                            out.push(((f, i), target, EdgeType::Implements));
                        }
                    }
                }
            }
        }
        out
    }

    fn canon(&self, n: &str) -> String {
        self.alias.get(n).cloned().unwrap_or_else(|| n.to_string())
    }

    pub(crate) fn file_index(&self, path: &str) -> Option<usize> {
        self.files.binary_search_by(|(p, _)| p.as_str().cmp(path)).ok()
    }

    pub(crate) fn path(&self, f: usize) -> &str {
        &self.files[f].0
    }

    fn all_subclasses(&self, c: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut todo = vec![c.to_string()];
        while let Some(x) = todo.pop() {
            for s in self.subclasses.get(&x).into_iter().flatten() {
                if out.insert(s.clone()) {
                    todo.push(s.clone());
                }
            }
        }
        out
    }

    /// First class level up the repository hierarchy that implements the selector.
    fn lookup(&self, cls: &str, side: Side, sel: &str) -> Option<&Vec<Impl>> {
        let mut seen = HashSet::new();
        let mut c = cls.to_string();
        loop {
            if !seen.insert(c.clone()) {
                return None;
            }
            if let Some(found) = self.impls.get(&(c.clone(), side, sel.to_string())) {
                if !found.is_empty() {
                    return Some(found);
                }
            }
            c = self.superclass.get(&c)?.clone();
        }
    }

    fn dispatch(&self, cls: &str, side: Side, sel: &str, exact: bool, resolver: &'static str) -> Res {
        let found = self.lookup(cls, side, sel);
        let overrides = !exact
            && self.all_subclasses(cls).iter().any(|s| self.impls.get(&(s.clone(), side, sel.to_string())).is_some_and(|v| !v.is_empty()));
        match found {
            None => Res::Unresolved(if overrides { "dynamic_dispatch" } else { "external" }),
            Some(v) if v.len() > 1 => Res::Unresolved("ambiguous"),
            Some(_) if overrides => Res::Unresolved("dynamic_dispatch"),
            Some(v) => match v[0] {
                Impl::Synthesized => Res::Unresolved("synthesized"),
                m => Res::Edge(m, resolver),
            },
        }
    }

    /// (class, side) of the method enclosing a site.
    fn current(&self, f: usize, caller: &Option<Caller>) -> Option<(String, Side)> {
        let Some(Caller::Method { at }) = caller else { return None };
        let m = &self.files[f].1;
        let x = m.methods.iter().find(|x| x.start == *at)?;
        let c = &m.containers[x.container];
        if c.kind == "protocol" {
            return None;
        }
        Some((self.canon(&c.name), side(&x.kind)))
    }

    fn class_of(&self, ty: &TypeRef, current: &Option<(String, Side)>) -> Option<String> {
        if ty.self_type {
            return current.as_ref().map(|(c, _)| c.clone());
        }
        if let Some(c) = &ty.class {
            // `T *` where T is a repository typedef of an object type (`typedef C<…> T`, `typedef C T`)
            let mut c = c;
            let mut seen = HashSet::new();
            while let Some((base, false)) = self.typedefs.get(c) {
                if !seen.insert(c) || self.superclass.contains_key(c) {
                    break;
                }
                c = base;
            }
            return Some(self.canon(c));
        }
        // `T` where T is a repository typedef of an object pointer (`typedef C *T`)
        match ty.name.as_ref().and_then(|n| self.typedefs.get(n)) {
            Some((base, true)) => Some(self.canon(base)),
            _ => None,
        }
    }

    /// Declarations of a property of a class up the repository hierarchy (first level).
    fn property(&self, cls: &str, name: &str) -> Option<&Vec<(String, Option<String>, TypeRef)>> {
        let mut seen = HashSet::new();
        let mut c = cls.to_string();
        loop {
            if !seen.insert(c.clone()) {
                return None;
            }
            if let Some(p) = self.props.get(&c).and_then(|p| p.get(name)) {
                return Some(p);
            }
            c = self.superclass.get(&c)?.clone();
        }
    }

    /// The type of declarations that all agree, class aliases identified (alternative
    /// branches may declare different types).
    fn agreed<'t>(&self, types: impl IntoIterator<Item = &'t TypeRef>) -> Option<TypeRef> {
        let mut out: Option<TypeRef> = None;
        for t in types {
            let mut t = t.clone();
            t.class = t.class.as_deref().map(|c| self.canon(c));
            match &out {
                None => out = Some(t),
                Some(o) if *o == t => {}
                Some(_) => return Some(TypeRef { id: true, ..Default::default() }),
            }
        }
        out
    }

    /// Declared return type of a selector found up the repository hierarchy: the explicit
    /// method declarations of a class level, else the properties whose getter it is.
    fn return_type(&self, cls: &str, side: Side, sel: &str) -> Option<TypeRef> {
        let mut seen = HashSet::new();
        let mut c = cls.to_string();
        loop {
            if !seen.insert(c.clone()) {
                return None;
            }
            if let Some(v) = self.returns.get(&(c.clone(), side, sel.to_string())) {
                return self.agreed(v);
            }
            if let Some(props) = self.props.get(&c) {
                let getters: Vec<&TypeRef> = props.values().flatten().filter(|(g, _, _)| g == sel).map(|(_, _, t)| t).collect();
                if !getters.is_empty() {
                    return self.agreed(getters);
                }
            }
            c = self.superclass.get(&c)?.clone();
        }
    }

    fn ivar_type(&self, cls: &str, name: &str) -> Option<TypeRef> {
        let mut seen = HashSet::new();
        let mut c = cls.to_string();
        loop {
            if !seen.insert(c.clone()) {
                return None;
            }
            if let Some(t) = self.ivars.get(&c).and_then(|v| v.get(name)) {
                return self.agreed(t);
            }
            c = self.superclass.get(&c)?.clone();
        }
    }

    /// Static receiver of a site: (class, side, exact dispatch, resolver) or a reason.
    fn receiver(&self, f: usize, recv: &Recv, current: &Option<(String, Side)>) -> Result<(String, Side, bool, &'static str), &'static str> {
        match recv {
            Recv::Super => {
                let (cls, sd) = current.clone().ok_or("receiver_type")?;
                let sup = self.superclass.get(&cls).ok_or("external")?;
                Ok((sup.clone(), sd, true, "objc_super_v1"))
            }
            Recv::SelfRef => {
                let (cls, sd) = current.clone().ok_or("receiver_type")?;
                Ok((cls, sd, false, "objc_message_v1"))
            }
            Recv::Name { name } => {
                if let Some((cls, _)) = current {
                    if let Some(t) = self.ivar_type(cls, name) {
                        let c = self.class_of(&t, current).ok_or("receiver_type")?;
                        return Ok((c, "-", false, "objc_message_v1"));
                    }
                }
                if self.globals.contains(name) || (self.defines.contains(name) && !self.alias.contains_key(name)) {
                    return Err("receiver_type");
                }
                // a repository typedef of an object type names its class (`typedef C<…> T`)
                let cls = match self.typedefs.get(name) {
                    Some((base, false)) => self.canon(base),
                    _ => self.canon(name),
                };
                Ok((cls, "+", true, "objc_class_v1"))
            }
            Recv::Typed { ty: TypeRef { value: Some(value), .. } } => match self.receiver(f, value, current)? {
                (_, "+", ..) => Err("receiver_type"),
                found => Ok(found),
            },
            Recv::Either { a, b } => {
                let (a, b) = (self.receiver(f, a, current)?, self.receiver(f, b, current)?);
                if a.0 == b.0 && a.1 == "-" && b.1 == "-" { Ok((a.0, "-", false, "objc_message_v1")) } else { Err("receiver_type") }
            }
            Recv::Element { .. } => {
                let c = self.type_of(f, recv, current).and_then(|t| self.class_of(&t, current)).ok_or("receiver_type")?;
                Ok((c, "-", false, "objc_message_v1"))
            }
            Recv::Typed { ty } => {
                let c = self.class_of(ty, current).ok_or("receiver_type")?;
                Ok((c, "-", false, "objc_message_v1"))
            }
            Recv::Ivar { name } => {
                let (cls, _) = current.clone().ok_or("receiver_type")?;
                let t = self.ivar_type(&cls, name).ok_or("receiver_type")?;
                let c = self.class_of(&t, current).ok_or("receiver_type")?;
                Ok((c, "-", false, "objc_message_v1"))
            }
            Recv::Prop { base, name } => {
                // `items.firstObject` of a collection with a written element type
                if let Some(c) = self.collection(f, base, name, current).and_then(|t| self.class_of(&t, current)) {
                    return Ok((c, "-", false, "objc_message_v1"));
                }
                let (b, sd, _, _) = self.receiver(f, base, current)?;
                // a declared property, or a getter used with dot syntax (implicit property)
                let ty = match self.property(&b, name) {
                    Some(decls) => self.agreed(decls.iter().map(|(_, _, t)| t)).ok_or("receiver_type")?,
                    None => self.return_type(&b, sd, name).ok_or("receiver_type")?,
                };
                let c = self.class_of(&ty, current).ok_or("receiver_type")?;
                Ok((c, "-", false, "objc_message_v1"))
            }
            Recv::Message { at } => {
                let c = self.message_result(f, *at, current).ok_or("receiver_type")?;
                Ok((c, "-", false, "objc_message_v1"))
            }
            Recv::Expr => Err("receiver_type"),
        }
    }

    /// the written type of a receiver, with its type arguments.
    fn type_of(&self, f: usize, recv: &Recv, current: &Option<(String, Side)>) -> Option<TypeRef> {
        match recv {
            Recv::Typed { ty } => match &ty.value {
                Some(value) => self.type_of(f, value, current),
                None => Some(ty.clone()),
            },
            Recv::Ivar { name } | Recv::Name { name } => self.ivar_type(&current.as_ref()?.0, name),
            Recv::Prop { base, name } => self.collection(f, base, name, current).or_else(|| {
                let (b, sd, _, _) = self.receiver(f, base, current).ok()?;
                match self.property(&b, name) {
                    Some(decls) => self.agreed(decls.iter().map(|(_, _, t)| t)),
                    None => self.return_type(&b, sd, name),
                }
            }),
            Recv::Message { at } => {
                let site = self.files[f].1.sites.iter().find(|s| s.kind == "message" && s.start == *at)?;
                let recv = site.recv.as_ref()?;
                self.collection(f, recv, &site.name, current).or_else(|| {
                    let (b, sd, _, _) = self.receiver(f, recv, current).ok()?;
                    self.return_type(&b, sd, &site.name)
                })
            }
            Recv::Element { base } => self.collection(f, base, "[]", current),
            Recv::Either { a, b } => self.type_of(f, a, current).filter(|a| self.type_of(f, b, current).as_ref() == Some(a)),
            Recv::Super | Recv::SelfRef | Recv::Expr => None,
        }
    }

    /// the element a selector or an index takes from a Foundation collection whose element type the
    /// source writes (`NSArray<Node *> *`).
    fn collection(&self, f: usize, base: &Recv, selector: &str, current: &Option<(String, Side)>) -> Option<TypeRef> {
        let ty = self.type_of(f, base, current).filter(|t| !t.args.is_empty())?;
        let position = match ty.class.as_deref()? {
            "NSArray" | "NSMutableArray" | "NSOrderedSet" | "NSMutableOrderedSet" => match selector {
                "[]" | "firstObject" | "lastObject" | "objectAtIndex:" | "objectAtIndexedSubscript:" => 0,
                _ => return None,
            },
            "NSSet" | "NSMutableSet" => match selector {
                "anyObject" | "member:" => 0,
                _ => return None,
            },
            "NSDictionary" | "NSMutableDictionary" => match selector {
                "[]" | "objectForKey:" | "objectForKeyedSubscript:" => 1,
                _ => return None,
            },
            _ => return None,
        };
        ty.args.get(position).cloned()
    }

    /// Class of the result of the message site starting at `at` (declared return type in
    /// the repository, `instancetype` and the alloc/new/init families: the receiver's class).
    fn message_result(&self, f: usize, at: usize, current: &Option<(String, Side)>) -> Option<String> {
        if let Some(r) = self.msg_cache.borrow().get(&(f, at)) {
            return r.clone();
        }
        let site = self.files[f].1.sites.iter().find(|s| s.kind == "message" && s.start == at)?.clone();
        let recv = site.recv.as_ref()?;
        // `self` in a class method has type Class: results related to it are `id` (as clang)
        if matches!(recv, Recv::SelfRef) && current.as_ref().is_some_and(|(_, sd)| *sd == "+") {
            self.msg_cache.borrow_mut().insert((f, at), None);
            return None;
        }
        let element = self.collection(f, recv, &site.name, current).and_then(|t| self.class_of(&t, current));
        let r = element.or_else(|| self.receiver(f, recv, current).ok().and_then(|(cls, sd, _, _)| {
            match self.return_type(&cls, sd, &site.name) {
                Some(t) if t.instancetype => Some(cls),
                Some(t) => match self.class_of(&t, current) {
                    Some(c) => Some(c),
                    None if t.id && related_family(&site.name) => Some(cls),
                    None => None,
                },
                None if related_family(&site.name) => Some(cls),
                None => None,
            }
        }));
        self.msg_cache.borrow_mut().insert((f, at), r.clone());
        r
    }

    /// A dot access whose base is declared with a non-object type (a C struct field, e.g.
    /// `CGRect r; r.size.width`): not an Objective-C site.
    pub(crate) fn is_struct_access(&self, recv: &Recv, current: &Option<(String, Side)>) -> bool {
        // a C type the source names (primitive, struct/union/enum specifier); a bare type
        // name may be an SDK typedef of an object type and stays a site
        let scalar = |ty: &TypeRef| ty.scalar && ty.name.is_none() && self.class_of(ty, current).is_none();
        match recv {
            Recv::Typed { ty } => scalar(ty),
            Recv::Prop { base, .. } => self.is_struct_access(base, current),
            Recv::Name { name } | Recv::Ivar { name } => current
                .as_ref()
                .and_then(|(cls, _)| self.ivar_type(cls, name))
                .is_some_and(|ty| scalar(&ty)),
            _ => false,
        }
    }

    pub(crate) fn site_current(&self, f: usize, site: &Site) -> Option<(String, Side)> {
        self.current(f, &site.caller)
    }

    pub(crate) fn resolve(&self, f: usize, site: &Site) -> Res {
        let current = self.current(f, &site.caller);
        match site.kind.as_str() {
            "call" | "value" => {
                if site.local_callee {
                    return Res::Unresolved("block");
                }
                let cands: Vec<&(usize, usize, bool)> =
                    self.functions.get(&site.name).into_iter().flatten().filter(|(ff, _, st)| !*st || *ff == f).collect();
                match cands.as_slice() {
                    [one] => Res::Edge(Impl::Method(one.0, one.1), "objc_function_v1"),
                    [] if self.macros.contains(&site.name) => Res::Unresolved("macro"),
                    [] => Res::Unresolved("external"),
                    _ => Res::Unresolved("ambiguous"),
                }
            }
            "message" => {
                let Some(recv) = &site.recv else { return Res::Unresolved("receiver_type") };
                match self.receiver(f, recv, &current) {
                    Err(reason) => Res::Unresolved(reason),
                    Ok((cls, sd, exact, resolver)) => self.dispatch(&cls, sd, &site.name, exact, resolver),
                }
            }
            _ => {
                let Some(recv) = &site.recv else { return Res::Unresolved("receiver_type") };
                match self.receiver(f, recv, &current) {
                    Err(reason) => Res::Unresolved(reason),
                    Ok((cls, sd, exact, resolver)) => {
                        let sel = match self.property(&cls, &site.name).and_then(|d| d.first()) {
                            Some((g, s, _)) => {
                                if site.setter {
                                    s.clone().unwrap_or_else(|| setter_name(&site.name))
                                } else {
                                    g.clone()
                                }
                            }
                            None if site.setter => setter_name(&site.name),
                            None => site.name.clone(),
                        };
                        self.dispatch(&cls, sd, &sel, exact, resolver)
                    }
                }
            }
        }
    }
}

fn setter_name(name: &str) -> String {
    let mut c = name.chars();
    let cap = c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default();
    format!("set{cap}:")
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let mut files = Vec::new();
    let mut method_nodes: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut function_nodes: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut container_nodes: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut callers = Vec::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if p.get_string("language") != Some("objc") {
            continue;
        }
        let Some(path) = p.get_string("path") else { continue };
        if node.node_type == NodeType::CodeFile {
            if let Some(model) = p.get_string("objc_model").and_then(|m| serde_json::from_str::<Model>(m).ok()) {
                files.push((path.to_string(), model));
            }
        }
        if let Some(i) = p.get_int("objc_method") {
            method_nodes.insert((path.to_string(), i as usize), id);
        }
        if let Some(i) = p.get_int("objc_function") {
            function_nodes.insert((path.to_string(), i as usize), id);
        }
        if let Some(i) = p.get_int("objc_container") {
            container_nodes.insert((path.to_string(), i as usize), id);
        }
        if p.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if files.is_empty() {
        return;
    }
    // definition start -> node, per file
    let mut targets: HashMap<(String, usize), NodeId> = HashMap::new();
    for (path, m) in &files {
        for (i, x) in m.methods.iter().enumerate() {
            if x.definition {
                if let Some(id) = method_nodes.get(&(path.clone(), i)) {
                    targets.insert((path.clone(), x.start), *id);
                }
            }
        }
        for (i, x) in m.functions.iter().enumerate() {
            if let Some(id) = function_nodes.get(&(path.clone(), i)) {
                targets.insert((path.clone(), x.start), *id);
            }
        }
    }
    // the sites of each file (for message results used as receivers)
    let mut sites_of: HashMap<String, Vec<Site>> = HashMap::new();
    for caller in &callers {
        let node = graph.get_node(*caller).unwrap();
        let Some(path) = node.properties.get_string("path") else { continue };
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        for s in sites {
            if let Ok(site) = serde_json::from_value::<Site>(s["objc_site"].clone()) {
                sites_of.entry(path.to_string()).or_default().push(site);
            }
        }
    }
    for (path, m) in files.iter_mut() {
        m.sites = sites_of.remove(path).unwrap_or_default();
    }
    let resolver = Resolver::new(files);
    // idempotent (an edge of the same kind already there is kept)
    for (source, target, edge) in resolver.supertype_edges() {
        let node = |(f, i): (usize, usize)| container_nodes.get(&(resolver.path(f).to_string(), i)).copied();
        let (Some(s), Some(t)) = (node(source), node(target)) else { continue };
        if graph.get_edges_between(s, t).unwrap_or_default().into_iter().any(|e| graph.get_edge(e).is_ok_and(|e| e.edge_type == edge)) {
            continue;
        }
        let _ = graph.add_edge(s, t, edge, PropertyMap::new().with("resolver", "objc_supertype_v1").with("resolved_by", "objc_supertype"));
    }
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let Some(path) = node.properties.get_string("path").map(str::to_owned) else { continue };
        let f = resolver.file_index(&path);
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("objc_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let (Some(f), Ok(s)) = (f, serde_json::from_value::<Site>(site["objc_site"].clone())) else {
                site["reason"] = "invalid".into();
                remaining.push(site);
                continue;
            };
            if s.kind == "property" && s.recv.as_ref().is_some_and(|r| resolver.is_struct_access(r, &resolver.site_current(f, &s))) {
                continue; // a struct field, not a property
            }
            match resolver.resolve(f, &s) {
                Res::Unresolved(reason) => {
                    site["reason"] = reason.into();
                    remaining.push(site);
                }
                Res::Edge(Impl::Method(tf, start), resolver_name) => {
                    let tpath = resolver.path(tf).to_string();
                    let Some(&target) = targets.get(&(tpath, start)) else {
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
                        .with("call_site_callee", site["callee"].as_str().unwrap_or("").to_owned())
                        .with("call_site_kind", s.kind.clone())
                        .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
                    for (source, destination) in
                        [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")]
                    {
                        if let Some(value) = site[source].as_i64() {
                            props = props.with(destination, value);
                        }
                    }
                    let _ = graph.add_edge(caller, target, EdgeType::Calls, props);
                }
                Res::Edge(Impl::Synthesized, _) => {
                    site["reason"] = "synthesized".into();
                    remaining.push(site);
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

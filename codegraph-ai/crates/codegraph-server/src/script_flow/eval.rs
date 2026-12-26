// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the value an expression has, as far as the source proves it.
use super::ir::*;
use super::Outcome;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType};
use codegraph_typescript::ModuleUse;
use serde_json::Value as Json;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const MAX_FILE_BYTES: u64 = crate::indexer::MAX_SOURCE_BYTES;
const CACHED_UNITS: usize = 256;
/// Files let go at once when the cache is full: what was evaluated goes with them.
const DROPPED_UNITS: usize = 64;
const MAX_DEPTH: usize = 60;
/// The value of `Symbol(…)`.
pub(super) const SYMBOL: &str = "Symbol()";
/// Evaluations per site: past the bound the value is unknown.
const MAX_STEPS: u32 = 20_000;

#[derive(Clone, Debug)]
pub(super) struct ClassRef {
    pub unit: Rc<Unit>,
    pub id: ClassId,
    pub args: Rc<Vec<V>>,
}

#[derive(Clone, Debug)]
pub(super) struct FuncRef {
    pub unit: Rc<Unit>,
    pub id: FuncId,
    /// Overload headers of the same name.
    pub headers: Rc<Vec<FuncId>>,
    pub env: Env,
    /// The object the method was taken from.
    pub recv: Option<Box<V>>,
    /// Named where it is defined; a function held by a variable is not followed (its calls are references).
    pub direct: bool,
}

#[derive(Clone, Debug)]
pub(super) enum V {
    /// The source shows the value cannot be told: a rebound name, `any`, several classes.
    Blocked,
    /// Not read here.
    Unknown,
    Null,
    Prim,
    /// A value of a type declared outside the repository.
    Foreign,
    /// A name of a module outside the repository, or of the language (`builtins.list`, `Array`).
    Ext(Rc<str>),
    Inst(ClassRef),
    Class(ClassRef),
    Func(FuncRef),
    /// A module: its file, and its dotted name in Python.
    Module(Option<Rc<str>>, Rc<str>),
    Space(Rc<Unit>, ScopeId),
    List(Box<V>),
    Iter(Box<V>),
    Dict(Box<V>, Box<V>),
    /// `Record<string, T>`
    Rec(Box<V>),
    /// The name a mapped type gives its parameter; only in [`EnvData::types`].
    Lit(Rc<str>),
    /// `A & B`: the members of each.
    Both(Vec<V>),
    Tuple(Vec<V>),
    Promise(Box<V>),
    /// The result of a `@contextmanager`
    Context(Box<V>),
    Object(Rc<Unit>, ObjId, Env),
    Struct(Rc<Unit>, TypeId, Env),
    Fn(Rc<Vec<V>>, Box<V>),
    Union(Vec<V>),
    /// What different assignments of one name or attribute leave in it: the member called must be the same. `true` when
    /// one run of one function chooses among them.
    Either(Vec<V>, bool),
    Super(ClassRef, bool, Box<V>),
    /// A method of a library value.
    Native(Box<V>, Rc<str>),
}

#[derive(Debug, Default)]
pub(super) struct EnvData {
    pub types: Vec<(String, V)>,
    /// The receiver a method body runs on: (unit, function), value of its first parameter.
    pub recv: Option<((u32, FuncId), V)>,
}

pub(super) type Env = Option<Rc<EnvData>>;

pub(super) fn boxed(v: V) -> Box<V> {
    Box::new(v)
}

impl ClassRef {
    pub fn class(&self) -> &Class {
        self.unit.class(self.id)
    }
    pub fn is(&self, o: &ClassRef) -> bool {
        self.unit.path == o.unit.path && self.id == o.id
    }
    pub fn env(&self, recv: Option<((u32, FuncId), V)>) -> Env {
        let types: Vec<(String, V)> = self.class().tparams.iter().cloned().zip(self.args.iter().cloned()).collect();
        (!types.is_empty() || recv.is_some()).then(|| Rc::new(EnvData { types, recv }))
    }
}

pub(super) fn same(a: &V, b: &V) -> bool {
    let all = |x: &[V], y: &[V]| x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b));
    match (a, b) {
        (V::Null, V::Null) | (V::Prim, V::Prim) | (V::Foreign, V::Foreign) => true,
        (V::Ext(a), V::Ext(b)) => a == b,
        (V::Inst(a), V::Inst(b)) | (V::Class(a), V::Class(b)) => {
            a.is(b) && (all(&a.args, &b.args) || a.args.is_empty() || b.args.is_empty())
        }
        (V::Func(a), V::Func(b)) => a.unit.path == b.unit.path && a.id == b.id,
        (V::Module(a, x), V::Module(b, y)) => a == b && (a.is_some() || x == y),
        (V::Space(a, x), V::Space(b, y)) => a.path == b.path && x == y,
        (V::List(a), V::List(b)) | (V::Iter(a), V::Iter(b)) | (V::Rec(a), V::Rec(b)) | (V::Promise(a), V::Promise(b)) | (V::Context(a), V::Context(b)) => same(a, b),
        (V::Dict(a, x), V::Dict(b, y)) => same(a, b) && same(x, y),
        (V::Tuple(a), V::Tuple(b)) | (V::Union(a), V::Union(b)) => all(a, b),
        (V::Object(a, x, _), V::Object(b, y, _)) => a.path == b.path && x == y,
        (V::Struct(a, x, _), V::Struct(b, y, _)) => a.path == b.path && x == y,
        (V::Native(a, x), V::Native(b, y)) => x == y && same(a, b),
        _ => false,
    }
}

/// One of several values: the single one they are, or their union. `None`/`null` never receives a call.
pub(super) fn join(values: Vec<V>) -> V {
    let mut flat: Vec<V> = Vec::new();
    let (mut nulls, mut unknown) = (false, None);
    for v in values {
        let parts = match v {
            V::Union(parts) => parts,
            V::Either(..) => vec![V::Blocked],
            one => vec![one],
        };
        for p in parts {
            match p {
                V::Null => nulls = true,
                V::Blocked => unknown = Some(V::Blocked),
                V::Unknown => {
                    if unknown.is_none() {
                        unknown = Some(V::Unknown);
                    }
                }
                // `xs || []`: an empty collection is one of the same elements
                p if empty(&p) && flat.iter().any(|f| same_kind(f, &p)) => {}
                p => {
                    if let Some(f) = flat.iter_mut().find(|f| empty(f) && same_kind(f, &p)) {
                        *f = p;
                    } else if !flat.iter().any(|f| same(f, &p)) {
                        flat.push(p);
                    }
                }
            }
        }
    }
    if let Some(u) = unknown {
        return u;
    }
    match flat.len() {
        0 if nulls => V::Null,
        0 => V::Blocked,
        1 => flat.pop().unwrap(),
        _ => V::Union(flat),
    }
}

/// A value taken out of a variable, a collection or a result: a function there is a value, not the name of its
/// definition.
pub(super) fn held(v: V) -> V {
    match v {
        V::Func(f) => V::Func(FuncRef { direct: false, ..f }),
        V::Union(parts) => V::Union(parts.into_iter().map(held).collect()),
        v => v,
    }
}

/// The values several assignments give to one name: an unread one may be anything.
pub(super) fn assigned(values: Vec<V>) -> V {
    let several = values.len() > 1;
    match join(values) {
        V::Unknown if several => V::Blocked,
        V::Union(parts) if several => V::Either(parts, true),
        v => v,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Want {
    Value,
    Type,
}

/// Where a class is looked for a member: a class, or a supertype outside what is read (its name when written).
#[derive(Clone, Debug)]
pub(super) enum Step {
    Class(ClassRef),
    /// `true`: certainly outside the repository.
    Gap(Option<Rc<str>>, bool),
}

struct NodeAt {
    start: u32,
    id: NodeId,
    class: bool,
}

/// The files of a graph and what was read from them.
pub(crate) struct Scripts<'g> {
    pub(super) graph: &'g CodeGraph,
    nodes: OnceCell<HashMap<String, HashMap<String, Vec<NodeAt>>>>,
    pub(super) python: OnceCell<HashMap<String, Vec<String>>>,
    pub(super) modules: OnceCell<codegraph_typescript::ModuleBindingIndex>,
    overridden: OnceCell<HashSet<NodeId>>,
    /// The files read last, with when each was asked last.
    #[allow(clippy::type_complexity)]
    units: RefCell<(u64, HashMap<String, (u64, Option<Rc<Unit>>)>)>,
    next_unit: Cell<u32>,
    memo: RefCell<HashMap<(u32, ExprId), V>>,
    pub(super) active: RefCell<HashSet<(u32, ExprId)>>,
    pub(super) found_modules: RefCell<HashMap<(String, String), super::resolve::Found>>,
    depth: Cell<usize>,
    steps: Cell<u32>,
    /// An evaluation was cut short (cycle or bound): nothing evaluated above it is kept.
    cut: Cell<bool>,
    /// The next attribute looked up gives a getter itself, not its value.
    accessor: Cell<bool>,
    /// The JavaScript classes that declare a member, by its name: file and name of the class.
    declaring: OnceCell<HashMap<String, Vec<(String, String)>>>,
    /// Whether a class under one declares a member, by file, class and member.
    below: RefCell<HashMap<(String, ClassId, String), bool>>,
    /// Types written in comments are not read, and nothing is kept.
    pub(super) undocumented: Cell<bool>,
    /// The next attribute is looked up without what this function assigns.
    without: Cell<Option<(u32, FuncId)>>,
    /// The fields of a class [`Scripts::replaced_fields`] found dead, by unit and class. Emptied with the units.
    replaced: RefCell<HashMap<(u32, ClassId, String), Rc<Vec<*const Field>>>>,
    /// The TypeScript files that assign a member of that name on another object, by the name.
    assigned_names: OnceCell<HashMap<String, Vec<String>>>,
    /// The classes of those objects, once read; `None` for an object whose class is not told.
    #[allow(clippy::type_complexity)]
    assigned_on: RefCell<HashMap<String, Option<Rc<Vec<Option<ClassRef>>>>>>,
    /// Attributes written outside their class, by name, once they are all read.
    #[allow(clippy::type_complexity)]
    outside: RefCell<Option<(HashMap<String, Vec<(ClassRef, V, Rc<str>)>>, bool)>>,
}

impl<'g> Scripts<'g> {
    pub(crate) fn new(graph: &'g CodeGraph) -> Self {
        Scripts {
            graph,
            nodes: OnceCell::new(),
            python: OnceCell::new(),
            modules: OnceCell::new(),
            overridden: OnceCell::new(),
            units: RefCell::new((0, HashMap::new())),
            next_unit: Cell::new(1),
            memo: RefCell::new(HashMap::new()),
            active: RefCell::new(HashSet::new()),
            found_modules: RefCell::new(HashMap::new()),
            depth: Cell::new(0),
            steps: Cell::new(0),
            cut: Cell::new(false),
            accessor: Cell::new(false),
            declaring: OnceCell::new(),
            below: RefCell::new(HashMap::new()),
            undocumented: Cell::new(false),
            without: Cell::new(None),
            replaced: RefCell::new(HashMap::new()),
            assigned_names: OnceCell::new(),
            assigned_on: RefCell::new(HashMap::new()),
            outside: RefCell::new(None),
        }
    }

    pub(super) fn unit(&self, path: &str) -> Option<Rc<Unit>> {
        {
            let mut units = self.units.borrow_mut();
            let (now, all) = &mut *units;
            *now += 1;
            if let Some((last, u)) = all.get_mut(path) {
                *last = *now;
                return u.clone();
            }
        }
        let load = || -> Option<Unit> {
            if std::fs::metadata(path).ok()?.len() > MAX_FILE_BYTES {
                return None;
            }
            let bytes = std::fs::read(path).ok()?;
            if path.ends_with(".py") || path.ends_with(".pyi") { super::python::lower(path, bytes) } else { super::ecma::lower(path, bytes) }
        };
        let unit = load().map(|mut u| {
            u.id = self.next_unit.get();
            self.next_unit.set(u.id + 1);
            Rc::new(u)
        });
        let mut units = self.units.borrow_mut();
        let now = units.0;
        if units.1.len() >= CACHED_UNITS {
            let mut asked: Vec<u64> = units.1.values().map(|(last, _)| *last).collect();
            asked.sort_unstable();
            let oldest = asked[DROPPED_UNITS];
            units.1.retain(|_, (last, _)| *last >= oldest);
            self.memo.borrow_mut().clear();
            self.replaced.borrow_mut().clear();
        }
        units.1.insert(path.to_owned(), (now, unit.clone()));
        unit
    }

    fn nodes(&self) -> &HashMap<String, HashMap<String, Vec<NodeAt>>> {
        self.nodes.get_or_init(|| {
            let mut all: HashMap<String, HashMap<String, Vec<NodeAt>>> = HashMap::new();
            for (id, n) in self.graph.iter_nodes() {
                let class = match n.node_type {
                    NodeType::Class | NodeType::Interface => true,
                    NodeType::Function => false,
                    _ => continue,
                };
                let (Some(path), Some(name), Some(line)) = (n.properties.get_string("path"), n.properties.get_string("name"), n.properties.get_int("line_start")) else { continue };
                if !super::resolve::is_script(path) {
                    continue;
                }
                let name = name.rsplit("::").next().unwrap_or(name).rsplit('.').next().unwrap_or(name);
                all.entry(path.to_owned()).or_default().entry(name.to_owned()).or_default().push(NodeAt { start: line.max(0) as u32, id, class });
            }
            all
        })
    }

    fn node(&self, path: &str, name: &str, lines: (u32, u32), class: bool) -> Option<NodeId> {
        if name.is_empty() && !class {
            // `export default function () {}` is registered by its place
            let prefix = format!("callback@{}:", lines.1);
            let mut at = self.nodes().get(path)?.iter().filter(|(n, _)| n.starts_with(&prefix)).flat_map(|(_, all)| all);
            return match (at.next(), at.next()) {
                (Some(one), None) => Some(one.id),
                _ => None,
            };
        }
        let Some(named) = self.nodes().get(path)?.get(name) else {
            // `X.prototype['m'] = function () {}` has no name there
            return if class { None } else { self.node(path, "", lines, false) };
        };
        let at: Vec<&NodeAt> = named.iter().filter(|n| n.class == class && lines.0 <= n.start && n.start <= lines.1).collect();
        match at[..] {
            [one] => Some(one.id),
            _ => {
                let exact: Vec<&&NodeAt> = at.iter().filter(|n| n.start == lines.1).collect();
                match exact[..] {
                    [one] => Some(one.id),
                    _ => None,
                }
            }
        }
    }

    pub(super) fn function_node(&self, f: &FuncRef) -> Option<NodeId> {
        self.node_of(&f.unit, f.id)
    }

    pub(super) fn node_of(&self, unit: &Unit, f: FuncId) -> Option<NodeId> {
        let func = unit.func(f);
        self.node(&unit.path, &func.name, func.lines, false)
    }

    pub(super) fn class_node(&self, c: &ClassRef) -> Option<NodeId> {
        self.node(&c.unit.path, &c.class().name, c.class().lines, true)
    }

    /// A method some subclass of the repository defines again: its body does not give the result of the call.
    pub(super) fn is_overridden(&self, f: &FuncRef) -> bool {
        let all = self.overridden.get_or_init(|| {
            let mut supers: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
            let mut members: HashMap<NodeId, Vec<(String, NodeId)>> = HashMap::new();
            let script = |id: NodeId| self.graph.get_node(id).ok().filter(|n| n.properties.get_string("path").is_some_and(super::resolve::is_script));
            for (_, e) in self.graph.iter_edges() {
                match e.edge_type {
                    EdgeType::Extends | EdgeType::Implements => supers.entry(e.source_id).or_default().push(e.target_id),
                    EdgeType::Contains => {
                        let (Some(owner), Some(member)) = (script(e.source_id), script(e.target_id)) else { continue };
                        if matches!(owner.node_type, NodeType::Class | NodeType::Interface) && member.node_type == NodeType::Function {
                            if let Some(name) = member.properties.get_string("name") {
                                let name = name.rsplit("::").next().unwrap_or(name).rsplit('.').next().unwrap_or(name);
                                members.entry(e.source_id).or_default().push((name.to_owned(), e.target_id));
                            }
                        }
                    }
                    _ => {}
                }
            }
            let mut out = HashSet::new();
            for (class, own) in &members {
                let mut stack = supers.get(class).cloned().unwrap_or_default();
                let mut seen: HashSet<NodeId> = HashSet::from([*class]);
                while let Some(up) = stack.pop() {
                    if !seen.insert(up) {
                        continue;
                    }
                    for (name, id) in members.get(&up).into_iter().flatten() {
                        if own.iter().any(|(n, _)| n == name) {
                            out.insert(*id);
                        }
                    }
                    stack.extend(supers.get(&up).into_iter().flatten());
                }
            }
            out
        });
        self.function_node(f).is_some_and(|id| all.contains(&id)) || f.unit.lang == Lang::JavaScript && f.unit.func(f.id).class.is_some_and(|id| {
            self.declared_below(&ClassRef { unit: f.unit.clone(), id, args: Rc::new(Vec::new()) }, &f.unit.func(f.id).name)
        })
    }

    /// A JavaScript class under this one declares the member: on a prototype, or in the body of a `class`
    fn declared_below(&self, class: &ClassRef, name: &str) -> bool {
        let all = self.declaring.get_or_init(|| {
            let mut all: HashMap<String, Vec<(String, String)>> = HashMap::new();
            for (_, n) in self.graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::CodeFile) {
                let (Some(path), Some(raw)) = (n.properties.get_string("path"), n.properties.get_string("typescript_prototype_facts")) else { continue };
                let Ok(facts) = serde_json::from_str::<Json>(raw) else { continue };
                for (owner, of) in facts["owners"].as_object().into_iter().flatten() {
                    for member in of["members"].as_object().into_iter().flatten().map(|(m, _)| m) {
                        all.entry(member.clone()).or_default().push((path.to_owned(), owner.clone()));
                    }
                }
                for (owner, members) in facts["classes"].as_object().into_iter().flatten() {
                    for member in members.as_array().into_iter().flatten().filter_map(|m| m.as_str()) {
                        all.entry(member.to_owned()).or_default().push((path.to_owned(), owner.clone()));
                    }
                }
            }
            all.values_mut().for_each(|v| v.sort());
            all
        });
        let Some(owners) = all.get(name) else { return false };
        let key = (class.unit.path.clone(), class.id, name.to_owned());
        if let Some(known) = self.below.borrow().get(&key) {
            return *known;
        }
        let below = owners.iter().any(|(path, owner)| {
            let Some(u) = self.unit(path) else { return false };
            (0..u.classes.len()).any(|i| {
                let k = ClassRef { unit: u.clone(), id: i as ClassId, args: Rc::new(Vec::new()) };
                k.class().name == *owner && !k.is(class) && self.is_subclass(&k, class)
            })
        });
        self.below.borrow_mut().insert(key, below);
        below
    }

    /// The class, or one above it, has a static member of that name: a comment that names the class may mean the class itself
    fn has_static(&self, class: &ClassRef, name: &str) -> bool {
        self.lineage(class).iter().any(|s| {
            let Step::Class(k) = s else { return false };
            let of = k.class();
            of.methods.get(name).is_some_and(|all| all.iter().any(|f| k.unit.func(*f).is_static)) || of.fields.get(name).is_some_and(|all| all.iter().any(|f| f.is_static))
                || k.unit.writes_by_key.contains_key(&format!("{}.{name}", of.name))
        })
    }

    /// The class of the object is told by a comment alone.
    fn only_documented(&self, u: &Rc<Unit>, object: ExprId) -> bool {
        let before = self.undocumented.replace(true);
        let bare = self.ex(u, object, &None);
        self.undocumented.set(before);
        !matches!(bare, V::Inst(_))
    }

    /// A constructor function is the class it makes.
    pub(super) fn as_class(&self, v: V) -> V {
        match &v {
            V::Func(f) => match f.unit.func(f.id).builds {
                Some(id) => V::Class(ClassRef { unit: f.unit.clone(), id, args: Rc::new(Vec::new()) }),
                None => v,
            },
            _ => v,
        }
    }

    /// `new f()` gives the object it makes, not another one the function returns.
    fn makes_itself(&self, c: &ClassRef) -> bool {
        let Some(maker) = c.class().maker else { return true };
        c.unit.func(maker).returns.iter().all(|e| {
            let mut e = *e;
            while let E::Same(k) = c.unit.expr(e).kind {
                e = k;
            }
            match &c.unit.expr(e).kind {
                E::Null | E::Prim | E::Text(_) | E::This(_) => true,
                // `if (!(this instanceof X)) return new X();`
                E::New { callee, .. } => matches!(self.as_class(self.ex(&c.unit, *callee, &None)), V::Class(d) if d.is(c)),
                _ => matches!(self.ex(&c.unit, e, &None), V::Null | V::Prim) || matches!(self.ex(&c.unit, e, &None), V::Inst(d) if d.is(c)),
            }
        })
    }

    /// the getter `x.p` when all it gives is a function written in it: `x.p()` runs both.
    fn accessor_called(&self, object: &V, name: &str) -> Option<FuncRef> {
        if !matches!(object, V::Inst(_) | V::Class(_) | V::Object(..)) {
            return None;
        }
        self.accessor.set(true);
        let found = self.attr(object, name);
        self.accessor.set(false);
        let V::Func(f) = found else { return None };
        let (u, func) = (&f.unit, f.unit.func(f.id));
        if !func.is_property || func.kind == FuncKind::Signature || func.replaced || func.is_async || func.is_generator {
            return None;
        }
        let mut inner = false;
        for e in &func.returns {
            let mut e = *e;
            while let E::Same(k) = u.expr(e).kind {
                e = k;
            }
            match &u.expr(e).kind {
                E::Null => {}
                E::Func(_) => inner = true,
                E::Name(local) => {
                    let scope = self.owner_of(u, u.expr(e).scope, local).filter(|s| u.scope_within(*s, func.scope))?;
                    let [Bind { kind: B::Func(_), .. }] = u.scopes[scope as usize].binds[local][..] else { return None };
                    inner = true;
                }
                _ => return None,
            }
        }
        inner.then_some(f)
    }

    /// The decision for one open site of `path`.
    pub(crate) fn decide(&self, path: &str, site: &Json) -> Outcome {
        if site["reason"].as_str() == Some("function_reference") {
            return Outcome::Blocked;
        }
        let Some(unit) = self.unit(path) else { return Outcome::Unknown };
        let Some(expr) = locate(&unit, site) else { return Outcome::Unknown };
        // `this.m()` on a prototype runs the member a subclass, or another file, writes
        if matches!(site["prototypeBlocked"].as_str(), Some("subclass_override" | "written_elsewhere")) {
            return Outcome::Blocked;
        }
        self.begin();
        let outcome = self.decide_call(&unit, expr);
        if self.exhausted() {
            return Outcome::Blocked;
        }
        outcome
    }

    /// What the call of a site calls, as written.
    pub(super) fn callee_of(&self, path: &str, site: &Json) -> Option<(Rc<Unit>, ExprId)> {
        let unit = self.unit(path)?;
        let expr = locate(&unit, site)?;
        let E::Call { callee, .. } = unit.expr(expr).kind else { return None };
        Some((unit, callee))
    }

    /// Starts one independent evaluation.
    pub(super) fn begin(&self) {
        self.steps.set(0);
        self.depth.set(0);
        self.cut.set(false);
        self.active.borrow_mut().clear();
        if self.memo.borrow().len() > 200_000 {
            self.memo.borrow_mut().clear();
        }
    }

    pub(super) fn exhausted(&self) -> bool {
        self.steps.get() >= MAX_STEPS
    }

    fn decide_call(&self, unit: &Rc<Unit>, expr: ExprId) -> Outcome {
        match &unit.expr(expr).kind {
            E::Call { callee, .. } => {
                let callee = *callee;
                if let E::Super(class, _) = unit.expr(callee).kind {
                    // `super(…)` runs the constructor of the nearest superclass that writes one
                    return self.super_constructor(unit, class);
                }
                if let E::Attr(object, name) = &unit.expr(callee).kind {
                    if let Some(outcome) = self.dispatch(unit, *object, name, expr) {
                        return outcome;
                    }
                    let recv = self.ex(unit, *object, &None);
                    if let Some(f) = self.accessor_called(&recv, name) {
                        let node = self.function_node(&f).filter(|_| !self.replaced_here(unit, callee, name, &f));
                        return node.map_or(Outcome::Blocked, |id| Outcome::Edge(id, "accessor"));
                    }
                }
                let v = self.called(self.ex(unit, callee, &None));
                let mut outcome = self.target(&v);
                // `fsencode, fsdecode = _codecs()`: the name of the definition itself, wherever it was taken from
                if let (Outcome::Held(Some(id)), V::Func(f), E::Name(name) | E::Attr(_, name)) = (&outcome, &v, &unit.expr(callee).kind) {
                    if f.unit.func(f.id).name == *name && self.is_assigned(unit, callee) {
                        outcome = Outcome::Edge(*id, "visible_function");
                    }
                }
                if let (Outcome::Edge(..), V::Func(f), E::Attr(object, name)) = (&outcome, &v, &unit.expr(callee).kind) {
                    if let (E::This(This::Class(c, false)), Some(V::Inst(_))) = (&unit.expr(*object).kind, f.recv.as_deref()) {
                        let own = ClassRef { unit: unit.clone(), id: *c, args: Rc::new(Vec::new()) };
                        if own.class().maker.is_some() && self.declared_below(&own, name) {
                            return Outcome::Blocked;
                        }
                    }
                }
                if let (Outcome::Edge(..), V::Func(f), E::Attr(object, name), Lang::JavaScript) = (&outcome, &v, &unit.expr(callee).kind, unit.lang) {
                    if matches!(f.recv.as_deref(), Some(V::Inst(c)) if self.has_static(c, name)) && self.only_documented(unit, *object) {
                        return Outcome::Blocked;
                    }
                }
                // the file of the call replaces the method it would reach
                if let (Outcome::Edge(..), V::Func(f), E::Attr(_, name)) = (&outcome, &v, &unit.expr(callee).kind) {
                    if self.replaced_here(unit, callee, name, f) {
                        return Outcome::Blocked;
                    }
                }
                if let (Outcome::Unknown | Outcome::Held(_), E::Attr(object, name)) = (&outcome, &unit.expr(callee).kind) {
                    if self.is_accessor(&self.ex(unit, *object, &None), name) {
                        return Outcome::Blocked;
                    }
                }
                if let (Outcome::Blocked, E::Attr(object, _)) = (&outcome, &unit.expr(callee).kind) {
                    match self.ex(unit, *object, &None) {
                        V::Inst(c) => return Outcome::Typed(c.class().name.clone()),
                        _ => {}
                    }
                }
                outcome
            }
            E::New { callee, .. } => match self.called(self.ex(unit, *callee, &None)) {
                V::Class(c) => self.constructor(&c),
                // `new F()` of a constructor function
                V::Func(f) if f.direct => self.function_node(&f).map_or(Outcome::Unknown, |id| Outcome::Edge(id, "construct")),
                V::Func(_) => Outcome::Unknown,
                V::Unknown => Outcome::Unknown,
                _ => Outcome::Blocked,
            },
            _ => Outcome::Unknown,
        }
    }

    /// The file of the call gives the class of the method another one.
    fn replaced_here(&self, unit: &Rc<Unit>, callee: ExprId, name: &str, f: &FuncRef) -> bool {
        let x = unit.expr(callee);
        let owner = f.unit.func(f.id).class.map(|id| ClassRef { unit: f.unit.clone(), id, args: Rc::new(Vec::new()) });
        let recv = f.recv.as_deref().and_then(|r| match r {
            V::Inst(c) | V::Class(c) => Some(c.clone()),
            _ => None,
        });
        let lineage: Vec<ClassRef> = recv.map(|c| self.lineage(&c).into_iter().filter_map(|s| if let Step::Class(c) = s { Some(c) } else { None }).collect()).unwrap_or_default();
        owner.iter().chain(&lineage).any(|c| self.replaced_in(unit, c, name, matches!(f.recv.as_deref(), Some(V::Class(_))), Some((x.pos, x.block))))
    }

    /// a method called on a value built as one of
    /// several classes: those that declare it and accept the arguments.
    fn dispatch(&self, u: &Rc<Unit>, object: ExprId, name: &str, call: ExprId) -> Option<Outcome> {
        let E::Call { callee, args, .. } = &u.expr(call).kind else { return None };
        if u.lang == Lang::JavaScript {
            return None;
        }
        let named = u.lang == Lang::Python && matches!(u.expr(object).kind, E::Name(_) | E::Attr(..) | E::Call { .. });
        let parts = match self.ex(u, object, &None) {
            V::Union(parts) if named && self.built(u, object, 0) => parts,
            V::Union(_) => return self.each_of(u, object, *callee, name, args),
            V::Either(parts, true) if named && self.built(u, object, 0) => parts,
            _ => return None,
        };
        let mut found: Vec<FuncRef> = Vec::new();
        for p in &parts {
            let V::Inst(c) = p else { return None };
            match self.attr(p, name) {
                V::Func(f) if f.direct => {
                    if !found.iter().any(|g| g.unit.path == f.unit.path && g.id == f.id) {
                        found.push(f);
                    }
                }
                // the class has no such method, when all its bases are read
                V::Blocked if self.lineage(c).iter().all(|s| matches!(s, Step::Class(_)) || matches!(s, Step::Gap(Some(b), _) if self.transparent(b, name)))
                    && !self.declares(c, name) => {}
                _ => return Some(Outcome::Blocked),
            }
        }
        if let [one] = &found[..] {
            return Some(self.function_node(one).map_or(Outcome::Blocked, |id| Outcome::Edge(id, "union_member")));
        }
        let mut accepted = Vec::new();
        for f in &found {
            if accepts(f, args)? {
                accepted.push(self.function_node(f)?);
            }
        }
        accepted.sort_unstable();
        Some(match accepted[..] {
            [] => Outcome::Blocked,
            [one] => Outcome::Edge(one, "union_arity"),
            _ => Outcome::Alternatives(accepted, "dispatch"),
        })
    }

    /// a method of a value written as one of several classes: the method of each, when every one has it and takes
    /// the arguments.
    fn each_of(&self, u: &Rc<Unit>, object: ExprId, callee: ExprId, name: &str, args: &[Arg]) -> Option<Outcome> {
        let V::Union(parts) = self.ex(u, callee, &None) else { return None };
        let mut found: Vec<FuncRef> = Vec::new();
        for p in parts {
            let V::Func(f) = p else { return None };
            if !f.direct {
                return None;
            }
            if !found.iter().any(|g| g.unit.path == f.unit.path && g.id == f.id) {
                found.push(f);
            }
        }
        if found.len() < 2 {
            return None;
        }
        if self.doubtful(u, object, &None) || found.iter().any(|f| f.headers.is_empty() && refuses(f, args) || self.replaced_here(u, callee, name, f)) {
            return Some(Outcome::Blocked);
        }
        let mut targets = found.iter().map(|f| self.function_node(f)).collect::<Option<Vec<_>>>()?;
        targets.sort_unstable();
        Some(Outcome::Alternatives(targets, "dispatch"))
    }

    fn declares(&self, c: &ClassRef, name: &str) -> bool {
        self.lineage(c).iter().any(|s| matches!(s, Step::Class(k) if k.class().methods.contains_key(name) || k.class().fields.contains_key(name)))
    }

    /// The classes of a value come from what the code builds, not from a written union: `C()`, `f()` of a function without a
    /// written result, either side of `a or b`, a name or an attribute given only such values.
    fn built(&self, u: &Rc<Unit>, e: ExprId, depth: usize) -> bool {
        if depth > 6 {
            return false;
        }
        let one = |e: ExprId| matches!(self.ex(u, e, &None), V::Inst(_) | V::Null);
        match &u.expr(e).kind {
            E::Same(inner) => self.built(u, *inner, depth + 1),
            E::Alt(all) => all.iter().all(|v| one(*v) || self.defaulted(u, *v) || self.built(u, *v, depth + 1)),
            E::Call { callee, .. } => one(e) || match self.ex(u, *callee, &None) {
                V::Func(f) => f.unit.func(f.id).ret.is_none() && f.headers.is_empty(),
                V::Class(_) => true,
                V::Union(parts) => parts.iter().all(|p| matches!(p, V::Class(_))),
                _ => false,
            },
            E::Name(name) => {
                let x = u.expr(e);
                let Some(binds) = self.owner_of(u, x.scope, name).and_then(|s| u.scopes[s as usize].binds.get(name)) else { return false };
                binds.iter().all(|b| match &b.kind {
                    B::Value { ty: None, value: Some(v), path } => path.is_empty() && !b.foreign && (one(*v) || self.built(u, *v, depth + 1)),
                    _ => false,
                })
            }
            E::Attr(object, name) => match self.ex(u, *object, &None) {
                V::Inst(c) => {
                    self.lineage(&c).iter().all(|s| match s {
                        Step::Class(k) => k.class().fields.get(name).is_none_or(|all| all.iter().all(|f| f.ty.is_none() && f.path.is_empty()
                            && f.value.is_none_or(|v| matches!(self.ex(&k.unit, v, &None), V::Inst(_) | V::Null) || self.built(&k.unit, v, depth + 1)))),
                        Step::Gap(..) => true,
                    })
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// A parameter without a type whose default is `None`: what the caller passes is not known, and the code gives the other
    /// value itself.
    pub(super) fn defaulted(&self, u: &Unit, e: ExprId) -> bool {
        let x = u.expr(e);
        let E::Name(name) = &x.kind else { return false };
        let binds = self.owner_of(u, x.scope, name).and_then(|s| u.scopes[s as usize].binds.get(name));
        matches!(binds.map(|b| &b[..]), Some([Bind { kind: B::Param(f, i, path), .. }]) if path.is_empty() && self.none_default(u, *f, *i))
    }

    pub(super) fn none_default(&self, u: &Unit, f: FuncId, i: usize) -> bool {
        let func = u.func(f);
        func.kind != FuncKind::Value && func.params.get(i).is_some_and(|p| p.ty.is_none() && p.default.is_some_and(|d| matches!(u.expr(d).kind, E::Null)))
    }

    /// A construction is linked to the constructor the class writes itself, else to the class.
    fn constructor(&self, c: &ClassRef) -> Outcome {
        if let Some(f) = c.class().maker {
            return self.node_of(&c.unit, f).map_or(Outcome::Blocked, |id| Outcome::Edge(id, "construct"));
        }
        let Some(class) = self.class_node(c) else { return Outcome::Blocked };
        let name = if c.unit.lang == Lang::Python { "__init__" } else { "constructor" };
        let written: Vec<FuncId> = c.class().methods.get(name).into_iter().flatten().copied().filter(|f| c.unit.func(*f).kind != FuncKind::Signature).collect();
        let constructor = if let [one] = written[..] { self.node_of(&c.unit, one) } else { None };
        Outcome::Construct { class, constructor }
    }

    fn super_constructor(&self, unit: &Rc<Unit>, class: ClassId) -> Outcome {
        let own = ClassRef { unit: unit.clone(), id: class, args: Rc::new(Vec::new()) };
        for step in self.lineage(&own).into_iter().skip(1) {
            let Step::Class(c) = step else { return Outcome::Blocked };
            if let Some(list) = c.class().methods.get("constructor") {
                let v = self.select(&c, list, None, &V::Inst(own.clone()));
                return match v {
                    Some(V::Func(f)) => self.function_node(&f).map_or(Outcome::Blocked, |id| Outcome::Edge(id, "super_constructor")),
                    _ => Outcome::Blocked,
                };
            }
        }
        Outcome::Blocked
    }

    /// What calling a value calls.
    fn target(&self, v: &V) -> Outcome {
        match v {
            V::Func(f) => {
                if !f.direct {
                    return Outcome::Held(self.function_node(f));
                }
                let flow = match &f.recv {
                    None => "visible_function",
                    Some(r) if matches!(**r, V::Class(_)) => "static_member",
                    Some(r) if matches!(**r, V::Super(..)) => "super_class",
                    Some(_) => "receiver_type",
                };
                self.function_node(f).map_or(Outcome::Blocked, |id| Outcome::Edge(id, flow))
            }
            V::Class(c) => self.constructor(c),
            V::Inst(c) if c.unit.lang == Lang::Python => match self.attr(v, "__call__") {
                V::Func(f) => self.function_node(&f).map_or(Outcome::Blocked, |id| Outcome::Edge(id, "class_operator")),
                _ => Outcome::Blocked,
            },
            V::Union(parts) => {
                let mut all = parts.iter().map(|p| self.target(p));
                match all.next() {
                    Some(Outcome::Construct { .. }) => Outcome::Blocked,
                    Some(Outcome::Edge(id, flow)) if all.all(|o| matches!(o, Outcome::Edge(other, _) if other == id)) => Outcome::Edge(id, flow),
                    _ => Outcome::Unknown,
                }
            }
            V::Fn(..) => Outcome::Held(None),
            V::Unknown => Outcome::Unknown,
            _ => Outcome::Blocked,
        }
    }

    /// Runs one evaluation within the bounds.
    pub(super) fn bounded(&self, f: impl FnOnce() -> V) -> V {
        self.within_bounds(|| (f(), false)).0
    }

    pub(super) fn within_bounds(&self, f: impl FnOnce() -> (V, bool)) -> (V, bool) {
        let steps = self.steps.get() + 1;
        self.steps.set(steps);
        if steps >= MAX_STEPS || self.depth.get() >= MAX_DEPTH {
            self.cut.set(true);
            return (V::Unknown, false);
        }
        self.depth.set(self.depth.get() + 1);
        let out = f();
        self.depth.set(self.depth.get() - 1);
        out
    }

    pub(super) fn ex(&self, u: &Rc<Unit>, e: ExprId, env: &Env) -> V {
        let key = (u.id, e);
        if env.is_none() && !self.undocumented.get() {
            if let Some(v) = self.memo.borrow().get(&key) {
                return v.clone();
            }
        }
        if !self.active.borrow_mut().insert(key) {
            // the value depends on itself
            self.cut.set(true);
            return V::Unknown;
        }
        let before = self.cut.replace(false);
        let v = self.bounded(|| self.ex_inner(u, e, env));
        self.active.borrow_mut().remove(&key);
        if env.is_none() && !self.cut.get() && !self.undocumented.get() {
            self.memo.borrow_mut().insert(key, v.clone());
        }
        self.cut.set(before || self.cut.get());
        v
    }

    fn ex_inner(&self, u: &Rc<Unit>, e: ExprId, env: &Env) -> V {
        let x = u.expr(e);
        match &x.kind {
            E::Unknown | E::Yield => V::Unknown,
            E::Prim | E::Text(_) => V::Prim,
            E::Null => V::Null,
            E::Name(name) => {
                let v = self.name(u, x.scope, name, Some((x.pos, x.block)), Want::Value, env).0;
                self.tested(u, e, name, v, env)
            }
            E::This(this) => self.this(u, *this, env),
            E::Super(class, is_static) => {
                let own = ClassRef { unit: u.clone(), id: *class, args: Rc::new(Vec::new()) };
                let recv = if *is_static { V::Class(own.clone()) } else { V::Inst(own.clone()) };
                V::Super(own, *is_static, boxed(recv))
            }
            // the module's own exports
            E::Attr(object, name) if name == "exports" && u.commonjs && matches!(&u.expr(*object).kind, E::Name(m) if m == "module" && self.owner_of(u, x.scope, m).is_none()) => {
                match u.whole_export {
                    Some(_) if u.opaque_exports => V::Blocked,
                    Some(whole) if u.exports.is_empty() => self.whole(u, whole),
                    _ => V::Module(Some(u.path.as_str().into()), "".into()),
                }
            }
            E::Attr(object, name) => {
                let v = self.ex(u, *object, env);
                // `conf.node = x` elsewhere in the file: the literal no longer tells the property
                let key = key_of(u, e);
                let mut found = self.attr_in(u, &v, name);
                if let Some(key) = &key {
                    found = match &v {
                        // `self.local.session = C()`: an attribute only this file gives to a library object
                        V::Foreign | V::Blocked if u.writes_by_key.contains_key(key) => self.given(u, e, key, env),
                        V::Module(..) | V::Space(..) | V::Ext(_) | V::Null | V::Prim => found,
                        _ => self.rewritten(u, e, key, name, &v, found, env),
                    };
                    found = self.tested(u, e, key, found, env);
                }
                found
            }
            E::Call { callee, args, targs } => {
                let v = self.called(self.ex(u, *callee, env));
                if let (Lang::Python, E::Attr(object, name), Some(first)) = (u.lang, &u.expr(*callee).kind, args.first()) {
                    if name == "__new__" && self.plain_new(u, *object, env) {
                        return self.instance_of(&self.ex(u, first.value, env));
                    }
                }
                self.call(&v, u, args, targs, env, Some(e))
            }
            E::New { callee, args, targs } => match self.as_class(self.called(self.ex(u, *callee, env))) {
                V::Class(c) if !self.makes_itself(&c) => V::Blocked,
                V::Class(c) => self.construct(&c, u, args, targs, env),
                V::Ext(name) => self.library_new(&name, u, args, targs, env, e),
                V::Foreign => V::Foreign,
                V::Unknown => V::Unknown,
                _ => V::Blocked,
            },
            E::Index(object, literal) => {
                let v = self.ex(u, *object, env);
                self.index(&v, literal.as_ref(), u.lang)
            }
            E::Slice(object) => match self.ex(u, *object, env) {
                V::Tuple(items) => V::List(boxed(join(items))),
                v @ (V::List(_) | V::Prim | V::Foreign | V::Unknown) => v,
                _ => V::Blocked,
            },
            E::List(items) => V::List(boxed(self.elements(u, items, env))),
            E::Tuple(items) => {
                if items.iter().any(|i| matches!(u.expr(*i).kind, E::Spread(_))) {
                    return V::List(boxed(self.elements(u, items, env)));
                }
                V::Tuple(items.iter().map(|i| held(self.ex(u, *i, env))).collect())
            }
            E::Dict(pairs) if pairs.is_empty() => V::Dict(boxed(V::Null), boxed(V::Null)),
            E::Dict(pairs) => {
                let keys = pairs.iter().map(|(k, _)| self.ex(u, *k, env)).collect();
                let values = pairs.iter().map(|(_, v)| held(self.ex(u, *v, env))).collect();
                V::Dict(boxed(assigned(keys)), boxed(assigned(values)))
            }
            E::Spread(inner) => self.iterate_in(&self.ex(u, *inner, env), u.lang),
            E::Object(o) => V::Object(u.clone(), *o, env.clone()),
            E::Comp { key, value, lazy } => {
                let v = boxed(self.ex(u, *value, env));
                match key {
                    Some(k) => V::Dict(boxed(self.ex(u, *k, env)), v),
                    None if *lazy => V::Iter(v),
                    None => V::List(v),
                }
            }
            E::Alt(values) => {
                let known: Vec<ExprId> = values.iter().copied().filter(|v| !self.defaulted(u, *v)).collect();
                join(if known.is_empty() { values } else { &known }.iter().map(|v| self.ex(u, *v, env)).collect())
            }
            E::And(a, b) => {
                // `a and b` is `a` when it is falsy: an object of the repository may define its truth
                match self.ex(u, *a, env) {
                    V::Prim | V::Null => self.ex(u, *b, env),
                    a => join(vec![a, self.ex(u, *b, env)]),
                }
            }
            E::Await(inner) => {
                let v = self.ex(u, *inner, env);
                self.awaited(&v, u.lang)
            }
            E::Cast(ty) => self.ty(u, *ty, env),
            E::InstOf(class) => {
                let v = self.ex(u, *class, env);
                self.instance_of(&v)
            }
            E::Same(inner) => self.ex(u, *inner, env),
            E::Func(f) => V::Func(FuncRef { unit: u.clone(), id: *f, headers: Rc::new(Vec::new()), env: env.clone(), recv: None, direct: false }),
            E::Class(c) => V::Class(ClassRef { unit: u.clone(), id: *c, args: Rc::new(Vec::new()) }),
            E::Binary(method, a, b) => {
                let left = self.ex(u, *a, env);
                match &left {
                    V::Inst(_) => match self.attr(&left, method) {
                        V::Func(f) => {
                            let arg = Arg { value: *b, keyword: None, spread: false };
                            self.result(&f, u, &[arg], &[], env)
                        }
                        _ => V::Blocked,
                    },
                    V::List(x) if matches!(*method, "__add__" | "__or__" | "__and__" | "__sub__") => match self.ex(u, *b, env) {
                        V::List(y) => V::List(boxed(join(vec![(**x).clone(), *y]))),
                        _ => V::Blocked,
                    },
                    V::List(x) if *method == "__mul__" => V::List(x.clone()),
                    V::Prim => V::Prim,
                    V::Foreign => V::Foreign,
                    V::Unknown => V::Unknown,
                    _ => V::Blocked,
                }
            }
            E::Module(module) => self.module_value(u, module, ModuleUse::Require),
            E::Dynamic(module) => V::Promise(boxed(self.module_value(u, module, ModuleUse::Import))),
        }
    }

    pub(super) fn writes<'u>(&self, u: &'u Unit, key: &str) -> impl Iterator<Item = &'u Write> + 'u {
        u.writes_by_key.get(key).into_iter().flatten().map(|i| &u.writes[*i])
    }

    /// The value of a write, a function in it being only held.
    fn write_value(&self, u: &Rc<Unit>, w: &Write, env: &Env) -> V {
        if w.descriptor {
            return V::Blocked;
        }
        held(self.bound_value(u, w.scope, &w.bind, env))
    }

    /// The source shows that the write gives the object something to call under the name `member`: not through a symbol, with
    /// a value that is never called, by a descriptor that only changes how the property is listed, or from an object
    /// without that name. Under a name the source does not tell, only a function counts: options and state filled in
    /// (`setattr(self, k, v)`, `Object.assign(this, options)`) keep the link of a declared method.
    fn may_hide(&self, u: &Rc<Unit>, w: &Write, member: &str) -> bool {
        // a private member has no other way in than its class
        if member.starts_with('#') {
            return false;
        }
        if let Some(from) = w.from {
            let V::Object(d, o, _) = self.ex(u, from, &None) else { return false };
            let object = &d.objects[o as usize];
            return match object.props.get(member) {
                None => false,
                Some(Prop::Value(e)) if w.descriptor => self.describes_value(&self.ex(&d, *e, &None)),
                Some(Prop::Value(e)) => !matches!(self.ex(&d, *e, &None), V::Null | V::Prim),
                Some(Prop::Func(_)) => true,
            };
        }
        if w.key.is_some_and(|k| matches!(self.ex(u, k, &None), V::Ext(name) if &*name == SYMBOL)) {
            return false;
        }
        // `x[key] = x.m`: whatever the key is, `m` stays what it was
        if let (ANY_MEMBER, B::Value { value: Some(v), .. }) = (w.member.as_str(), &w.bind.kind) {
            if matches!(&u.expr(*v).kind, E::Attr(o, name) if name == member && key_of(u, *o).is_some_and(|k| key_of(u, w.object) == Some(k))) {
                return false;
            }
        }
        if w.key.and_then(|k| self.key_texts(u, k, 0)).is_some_and(|names| !names.iter().any(|n| n == member)) {
            return false;
        }
        if w.member == ANY_MEMBER && matches!(w.bind.kind, B::Opaque) {
            // `Object.setPrototypeOf(x, …)`; `x.__dict__.update(…)` is a name not told
            return u.lang != Lang::Python;
        }
        let value = self.bound_value(u, w.scope, &w.bind, &None);
        if w.member == ANY_MEMBER {
            // `x[Names.other] = f` names another member
            return matches!(value, V::Func(_)) && !w.key.is_some_and(|k| matches!(u.expr(k).kind, E::Attr(..)));
        }
        if w.descriptor { self.describes_value(&value) } else { !matches!(value, V::Null | V::Prim) }
    }

    /// The names a computed key may be: a constant, or one of a list written there that a loop or a callback runs over.
    fn key_texts(&self, u: &Unit, e: ExprId, depth: usize) -> Option<Vec<String>> {
        if depth > 4 {
            return None;
        }
        let bind = |e: ExprId| -> Option<&Bind> {
            let E::Name(name) = &u.expr(e).kind else { return None };
            match &u.scopes[self.owner_of(u, u.expr(e).scope, name)? as usize].binds[name][..] {
                [one] if !one.foreign => Some(one),
                _ => None,
            }
        };
        let list = |mut e: ExprId| -> Option<Vec<String>> {
            for _ in 0..4 {
                e = match &u.expr(e).kind {
                    E::List(items) | E::Tuple(items) => return items.iter().map(|i| if let E::Text(text) = &u.expr(*i).kind { Some(text.clone()) } else { None }).collect(),
                    E::Same(inner) => *inner,
                    E::Name(_) => match &bind(e)?.kind {
                        B::Value { value: Some(v), path, .. } if path.is_empty() => *v,
                        _ => return None,
                    },
                    _ => return None,
                };
            }
            None
        };
        match &u.expr(e).kind {
            E::Text(text) => Some(vec![text.clone()]),
            E::Same(inner) => self.key_texts(u, *inner, depth + 1),
            E::Name(_) => match &bind(e)?.kind {
                B::Iter { value, path } if path.is_empty() => list(*value),
                B::Value { value: Some(v), path, .. } if path.is_empty() => self.key_texts(u, *v, depth + 1),
                B::Param(f, 0, path) if path.is_empty() => {
                    let Context::Arg { call, index, .. } = u.func(*f).context else { return None };
                    let E::Call { callee, args, .. } = &u.expr(call).kind else { return None };
                    match &u.expr(*callee).kind {
                        E::Attr(object, name) if name == "forEach" && index == 0 => list(*object),
                        // `each(['a', 'b'], function (name) { … })`
                        _ if index == 1 => list(args.first()?.value),
                        _ => None,
                    }
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn describes_value(&self, descriptor: &V) -> bool {
        match descriptor {
            V::Object(d, o, _) => d.objects[*o as usize].open || ["value", "get"].iter().any(|k| d.objects[*o as usize].props.contains_key(*k)),
            V::Rec(_) => false,
            _ => true,
        }
    }

    /// What the first name of `a.b.c` is: the object of a class for `this` and the first parameter of a method, else the
    /// scope of the variable.
    fn root_of(&self, u: &Unit, mut e: ExprId) -> Option<(bool, u32)> {
        loop {
            match &u.expr(e).kind {
                E::Attr(o, _) | E::Same(o) => e = *o,
                E::This(This::Class(c, _)) => return Some((true, *c)),
                E::Name(name) => {
                    let scope = self.owner_of(u, u.expr(e).scope, name)?;
                    if self.is_receiver(u, u.expr(e).scope, name) {
                        if let ScopeKind::Func(f) = u.scopes[scope as usize].kind {
                            return u.func(f).class.map(|c| (true, c));
                        }
                    }
                    return Some((false, scope));
                }
                _ => return None,
            }
        }
    }

    /// The writes `a.b = …` of the variable (or of the `self`/`this` of the class) the use reads.
    fn writes_of<'u>(&self, u: &'u Rc<Unit>, e: ExprId, key: &str) -> Vec<&'u Write> {
        let root = self.root_of(u, e);
        let any = key.rsplit_once('.').map(|(object, _)| format!("{object}.{ANY_MEMBER}"));
        let mut all: Vec<&Write> = self.writes(u, key).chain(any.iter().flat_map(|k| self.writes(u, k)))
            .filter(|w| root.is_some() && self.root_of(u, w.object) == root)
            .filter(|w| w.member != ANY_MEMBER && !w.descriptor || self.may_hide(u, w, key.rsplit('.').next().unwrap_or(""))).collect();
        all.sort_by_key(|w| w.bind.at);
        all
    }

    /// What the file gives to an attribute of an object it did not define.
    fn given(&self, u: &Rc<Unit>, e: ExprId, key: &str, env: &Env) -> V {
        assigned(self.writes_of(u, e, key).into_iter().map(|w| self.write_value(u, w, env)).collect())
    }

    /// The value of `a.b` after the assignments of the same function that reach it. `base` is what the class says of
    /// `object`.
    #[allow(clippy::too_many_arguments)]
    fn rewritten(&self, u: &Rc<Unit>, e: ExprId, key: &str, member: &str, object: &V, base: V, env: &Env) -> V {
        let x = u.expr(e);
        let all = self.writes_of(u, e, key);
        if all.is_empty() {
            return base;
        }
        let root = key.split('.').next().unwrap_or(key);
        let frame = u.frame(x.block);
        let own_object = matches!(base, V::Func(_));
        let here: Vec<&Bind> = all.iter().filter(|w| u.frame(w.bind.block) == frame).map(|w| &w.bind).collect();
        // `self.m = …` is a field of the class, `self.a.m = …` changes the object in `self.a`
        let shared = root == "this" || self.is_receiver(u, x.scope, root);
        let instance = shared && key.matches('.').count() == 1;
        if here.is_empty() {
            // another function gives the method of this object another value; `self.m = …` is a field of the class
            return if own_object && !instance && all.iter().any(|w| u.frame(w.bind.block) != frame) { V::Blocked } else { base };
        }
        // the variable, or an object on the way, that names another object since
        let variable = self.owner_of(u, x.scope, root).and_then(|s| u.scopes[s as usize].binds.get(root)).map_or(&[][..], |b| b);
        let mut binds = here.clone();
        binds.extend(variable.iter().filter(|b| !b.foreign && b.at > 0 && u.frame(b.block) == frame));
        let mut prefix = key;
        while let Some((shorter, _)) = prefix.rsplit_once('.').filter(|(p, _)| p.contains('.')) {
            binds.extend(self.writes(u, shorter).map(|w| &w.bind).filter(|b| u.frame(b.block) == frame));
            prefix = shorter;
        }
        let reach = self.reaching(u, binds, Some((x.pos, x.block)));
        let written: Vec<&Bind> = reach.binds.iter().copied().filter(|b| here.iter().any(|h| std::ptr::eq(*h, *b))).collect();
        let certain = !reach.none && written.len() == reach.binds.len();
        // a TypeScript field keeps its written type; only a method can be hidden
        if u.lang == Lang::TypeScript && !own_object {
            return base;
        }
        // in a constructor, what it assigns further on is not there yet
        let constructor = |f: &FuncId| instance && (u.func(*f).builds.is_some() || u.func(*f).class.is_some() && matches!(u.func(*f).name.as_str(), "__init__" | "constructor"));
        let base = match self.function_of(u, x.scope).filter(constructor) {
            Some(f) if !certain && !own_object => {
                let before = self.without.replace(Some((u.id, f)));
                let base = self.attr_in(u, object, member);
                self.without.set(before);
                base
            }
            _ => base,
        };
        if written.is_empty() {
            return base;
        }
        let values: Vec<V> = written.iter().map(|b| all.iter().find(|w| std::ptr::eq(&w.bind, *b)).map_or(V::Blocked, |w| {
            if w.member == ANY_MEMBER && w.member != member { V::Blocked } else { self.write_value(u, w, env) }
        })).collect();
        let last = written.iter().map(|b| b.at).min().unwrap_or(0);
        // a call in between may assign the attribute of `self` again
        let disturbed = shared && u.sites.iter().any(|s| s.bytes.0 >= last && s.bytes.0 < x.pos && s.bytes.1 <= x.pos);
        let local = assigned(values);
        if certain && !disturbed {
            return local;
        }
        if own_object {
            return V::Blocked;
        }
        assigned(vec![local, base])
    }

    /// The function a scope is in.
    fn function_of(&self, u: &Unit, scope: ScopeId) -> Option<FuncId> {
        let mut at = Some(scope);
        while let Some(s) = at {
            if let ScopeKind::Func(f) = u.scopes[s as usize].kind {
                return Some(f);
            }
            at = u.scopes[s as usize].parent;
        }
        None
    }

    /// Between two places of a method, its object is given to other code that may read its attributes.
    fn hands_over(&self, u: &Unit, frame: BlockId, from: u32, to: u32) -> bool {
        let receiver = |e: ExprId| match &u.expr(e).kind {
            E::This(_) => true,
            E::Name(name) => self.is_receiver(u, u.expr(e).scope, name),
            _ => false,
        };
        u.sites.iter().filter(|s| from <= s.bytes.0 && s.bytes.0 < to && u.frame(u.expr(s.expr).block) == frame).any(|s| match &u.expr(s.expr).kind {
            // the constructors of the superclasses are read apart
            E::Call { callee, .. } if matches!(&u.expr(*callee).kind, E::Super(..)) || matches!(&u.expr(*callee).kind, E::Attr(_, m) if m == "__init__") => false,
            E::Call { callee, args, .. } | E::New { callee, args, .. } => {
                matches!(&u.expr(*callee).kind, E::Attr(o, _) if receiver(*o)) || args.iter().any(|a| receiver(a.value))
            }
            _ => false,
        })
    }

    /// The assignments and defaults of an attribute that a later one always replaces before the object is used: the
    /// constructors of the hierarchy run one inside the other.
    fn replaced_fields(&self, steps: &[Step], name: &str) -> Vec<*const Field> {
        let mut all: Vec<*const Field> = Vec::new();
        let mut dead: Vec<*const Field> = Vec::new();
        // what the constructors run so far leave, and whether they always leave something
        let (mut live, mut certain): (Vec<(&ClassRef, &Field)>, bool) = (Vec::new(), false);
        let swallows = |_: &[ExprId]| true;
        for c in steps.iter().rev().filter_map(|s| if let Step::Class(c) = s { Some(c) } else { None }) {
            let (u, python) = (&c.unit, c.unit.lang == Lang::Python);
            let Some(fields) = c.class().fields.get(name) else {
                if python && !live.is_empty() && !self.runs_super(c) {
                    certain = false;
                }
                continue;
            };
            let binds: Vec<Bind> = fields.iter().map(|f| Bind { kind: B::Opaque, at: f.at, block: f.block, foreign: false }).collect();
            let field_of = |b: &Bind| binds.iter().position(|o| std::ptr::eq(o, b)).map(|i| &fields[i]);
            let constructor = if python { "__init__" } else { "constructor" };
            let ctor = c.class().methods.get(constructor).and_then(|l| l.iter().copied().find(|f| u.func(*f).kind != FuncKind::Signature));
            let mut functions: Vec<FuncId> = fields.iter().filter(|f| f.assigned).filter_map(|f| f.func).collect();
            functions.sort_unstable();
            functions.dedup();
            if !python {
                // the initializers of a class run after `super()`
                if let Some(f) = fields.iter().rev().find(|f| !f.assigned && !f.is_static && f.value.is_some()) {
                    live = vec![(c, f)];
                    certain = true;
                }
            }
            all.extend(fields.iter().filter(|f| python || !f.is_static).map(|f| f as *const Field));
            for f in functions {
                let own: Vec<&Bind> = binds.iter().zip(fields).filter(|(_, d)| d.assigned && d.func == Some(f)).map(|(b, _)| b).collect();
                let Some(frame) = own.first().map(|b| u.frame(b.block)) else { continue };
                if own.iter().any(|b| u.frame(b.block) != frame) {
                    // assigned by a function inside: at any time
                    continue;
                }
                let reach = u.reach(&own, frame, None, &swallows);
                let stays = |b: &&Bind| reach.binds.iter().any(|r| std::ptr::eq(*r, *b));
                for b in own.iter().filter(|b| !stays(b)) {
                    let next = reach.binds.iter().map(|r| r.at).max().unwrap_or(0);
                    if !self.hands_over(u, frame, b.at, next) && Some(f) != ctor {
                        dead.extend(field_of(b).map(|f| f as *const Field));
                    }
                }
                if Some(f) != ctor {
                    continue;
                }
                let kept: Vec<(&ClassRef, &Field)> = own.iter().filter(|b| stays(b) || self.hands_over(u, frame, b.at, u32::MAX)).filter_map(|b| field_of(b)).map(|f| (c, f)).collect();
                let supers = self.super_calls(u, frame);
                let first = reach.binds.iter().map(|r| r.at).min().unwrap_or(0);
                let after = if python { supers.iter().all(|at| *at < first) } else { true };
                if !reach.none && after && !self.hands_over(u, frame, supers.first().copied().unwrap_or(0), first) {
                    // an object handed over by a constructor further up may be used with what that one gave it
                    live.retain(|(d, f)| f.assigned && self.hands_over(&d.unit, d.unit.frame(f.block), f.at, u32::MAX));
                    live.extend(kept);
                    certain = true;
                } else if certain && supers.first().is_some_and(|at| own.iter().all(|b| b.at < *at))
                    && !self.hands_over(u, frame, 0, supers[0]) && !live.iter().any(|(d, f)| self.hands_over(&d.unit, d.unit.frame(f.block), 0, f.at)) {
                    // `self.a = F(); super().__init__()`: the superclass assigns last
                } else {
                    live.extend(kept);
                    certain |= !reach.none;
                }
            }
        }
        if certain {
            let is_live = |f: &*const Field| live.iter().any(|(_, l)| std::ptr::eq(*l, *f));
            for step in steps {
                let Step::Class(c) = step else { continue };
                let python = c.unit.lang == Lang::Python;
                for f in c.class().fields.get(name).into_iter().flatten() {
                    let run = f.func.is_some_and(|g| matches!(c.unit.func(g).name.as_str(), "__init__" | "constructor"));
                    // a default of a Python class is hidden by the attribute of the object
                    if (run || !f.assigned && (python || !f.is_static)) && !is_live(&(f as *const Field)) && all.contains(&(f as *const Field)) {
                        dead.push(f);
                    }
                }
            }
        }
        dead
    }

    /// Where a constructor runs the one of a superclass.
    fn super_calls(&self, u: &Unit, frame: BlockId) -> Vec<u32> {
        let mut out: Vec<u32> = u.sites.iter().filter(|s| u.frame(u.expr(s.expr).block) == frame).filter(|s| match &u.expr(s.expr).kind {
            E::Call { callee, .. } => match &u.expr(*callee).kind {
                E::Super(..) => true,
                E::Attr(_, name) => name == "__init__",
                _ => false,
            },
            _ => false,
        }).map(|s| s.bytes.0).collect();
        out.sort_unstable();
        out
    }

    /// The Python class has no constructor, or one that runs another.
    fn runs_super(&self, c: &ClassRef) -> bool {
        let Some(list) = c.class().methods.get("__init__") else { return true };
        let scopes: Vec<ScopeId> = list.iter().map(|f| c.unit.func(*f).scope).collect();
        c.unit.sites.iter().any(|s| match &c.unit.expr(s.expr).kind {
            E::Call { callee, .. } => scopes.contains(&c.unit.expr(s.expr).scope) && matches!(&c.unit.expr(*callee).kind, E::Attr(_, name) if name == "__init__"),
            _ => false,
        })
    }

    /// `name` is the first parameter of a method: its attributes are fields of the class.
    fn is_receiver(&self, u: &Unit, scope: ScopeId, name: &str) -> bool {
        if u.lang != Lang::Python {
            return false;
        }
        let binds = self.owner_of(u, scope, name).and_then(|s| u.scopes[s as usize].binds.get(name));
        matches!(binds.map(|b| &b[..]), Some([Bind { kind: B::Param(f, 0, _), .. }]) if u.func(*f).class.is_some() && !u.func(*f).is_static)
    }

    /// The module of a class (or the file of a use) gives the class itself another member: `A.m = f`,
    /// `A.prototype.m = f`, `setattr(A, "m", f)`.
    fn replaced_in(&self, u: &Rc<Unit>, class: &ClassRef, member: &str, is_static: bool, at: Option<(u32, BlockId)>) -> bool {
        [member, ANY_MEMBER].iter().flat_map(|m| u.writes_by_member.get(*m).into_iter().flatten()).any(|i| {
            let w = &u.writes[*i];
            if w.declares {
                return false;
            }
            let frame = u.frame(w.bind.block);
            let runs = frame == 0 || at.is_some_and(|(pos, block)| u.frame(block) == frame && w.bind.at <= pos);
            if !runs {
                return false;
            }
            // in JavaScript the methods of the objects are on the prototype, the static ones on the class
            let (object, prototype) = match &u.expr(w.object).kind {
                E::Attr(o, name) if name == "prototype" => (*o, true),
                _ => (w.object, false),
            };
            // `Object.setPrototypeOf(A.prototype, …)` changes what `A` inherits, not what it declares
            if prototype && w.member == ANY_MEMBER && matches!(w.bind.kind, B::Opaque) && w.from.is_none() && class.class().methods.contains_key(member) {
                return false;
            }
            (u.lang == Lang::Python || prototype != is_static) && matches!(self.as_class(self.ex(u, object, &None)), V::Class(c) if c.is(class)) && self.may_hide(u, w, member)
        })
    }

    /// A method of the class gives its object the member through `setattr`, `Object.assign` and the like: not a field.
    fn fills_member(&self, class: &ClassRef, member: &str) -> bool {
        let u = &class.unit;
        [member, ANY_MEMBER].iter().flat_map(|m| u.writes_by_member.get(*m).into_iter().flatten()).any(|i| {
            let object = u.writes[*i].object;
            // what a method adds under a name it is given is new to the class
            let told = u.writes[*i].member != ANY_MEMBER || u.writes[*i].from.is_some() || matches!(u.writes[*i].bind.kind, B::Opaque);
            // `this.m = this.m.bind(this)` keeps the method; the other plain writes are fields
            let bound = matches!(&u.writes[*i].bind.kind, B::Value { value: Some(v), .. } if matches!(&u.expr(*v).kind, E::Call { callee, .. }
                if matches!(&u.expr(*callee).kind, E::Attr(o, bind) if bind == "bind" && matches!(&u.expr(*o).kind, E::Attr(_, name) if name == member))));
            told && !bound && matches!(u.expr(object).kind, E::This(_) | E::Name(_)) && self.root_of(u, object) == Some((true, class.id)) && self.may_hide(u, &u.writes[*i], member)
        })
    }

    /// `object.__new__(cls)`; `cls.__new__(cls)` or `super().__new__(cls)` where no class of the repository writes one.
    fn plain_new(&self, u: &Rc<Unit>, object: ExprId, env: &Env) -> bool {
        let object = self.ex(u, object, env);
        match &object {
            V::Ext(name) => &**name == "builtins.object",
            V::Super(c, ..) | V::Class(c) => self.lineage(c).iter().skip(usize::from(matches!(object, V::Super(..)))).all(|s| match s {
                Step::Class(k) => !k.class().methods.contains_key("__new__"),
                Step::Gap(Some(base), _) => base.starts_with("builtins.") || base.starts_with("typing.") || base.starts_with("abc."),
                Step::Gap(None, _) => false,
            }),
            _ => false,
        }
    }

    /// The callee is a name that assignments of the source fill, or a member of a module.
    fn is_assigned(&self, u: &Rc<Unit>, callee: ExprId) -> bool {
        let x = u.expr(callee);
        match &x.kind {
            E::Name(name) => self.owner_of(u, x.scope, name).and_then(|s| u.scopes[s as usize].binds.get(name))
                .is_some_and(|binds| binds.iter().all(|b| matches!(b.kind, B::Value { .. } | B::Import { .. }))),
            E::Attr(object, _) => matches!(self.ex(u, *object, &None), V::Module(..)),
            _ => false,
        }
    }

    /// The name is a property or a getter of the class: a call `x.p()` calls what it gives.
    fn is_accessor(&self, v: &V, name: &str) -> bool {
        let V::Inst(c) = v else { return false };
        self.lineage(c).iter().find_map(|s| match s {
            Step::Class(k) => k.class().methods.get(name).map(|list| list.iter().any(|f| k.unit.func(*f).is_property)),
            Step::Gap(..) => None,
        }).unwrap_or(false)
    }

    fn elements(&self, u: &Rc<Unit>, items: &[ExprId], env: &Env) -> V {
        if items.is_empty() {
            return V::Null;
        }
        assigned(items.iter().map(|i| held(self.ex(u, *i, env))).collect())
    }

    pub(super) fn this(&self, u: &Rc<Unit>, this: This, env: &Env) -> V {
        match this {
            This::Unknown => V::Blocked,
            This::Class(c, is_static) => {
                if let Some(((unit, f), v)) = env.as_ref().and_then(|e| e.recv.as_ref()) {
                    if *unit == u.id && u.func(*f).class == Some(c) {
                        return v.clone();
                    }
                }
                let args = u.class(c).tparams.iter().map(|t| self.type_variable(u, u.class(c).scope, t, env)).collect();
                let class = ClassRef { unit: u.clone(), id: c, args: Rc::new(args) };
                if is_static { V::Class(class) } else { V::Inst(class) }
            }
            This::Object(o) => V::Object(u.clone(), o, None),
            This::Typed(t) => self.ty(u, t, env),
        }
    }

    pub(super) fn instance_of(&self, v: &V) -> V {
        match v {
            V::Func(f) if f.unit.func(f.id).builds.is_some() => match self.as_class(v.clone()) {
                V::Class(c) => V::Inst(c),
                _ => V::Blocked,
            },
            V::Class(c) => V::Inst(c.clone()),
            V::Ext(name) if &**name == "builtins.tuple" => V::Tuple(Vec::new()),
            V::Ext(name) => self.library_type(name, &[], false),
            V::Tuple(all) => join(all.iter().map(|v| self.instance_of(v)).collect()),
            V::Unknown => V::Unknown,
            V::Foreign => V::Foreign,
            _ => V::Blocked,
        }
    }

    /// The value narrowed by the type tests in force where `e` stands.
    fn tested(&self, u: &Rc<Unit>, e: ExprId, key: &str, base: V, env: &Env) -> V {
        let mut value = base;
        for check in self.in_force(u, e, key) {
            value = self.checked(u, check, value, env).0;
        }
        value
    }

    /// The tests in force where `e` stands, `key` being its text.
    fn in_force<'u>(&self, u: &'u Rc<Unit>, e: ExprId, key: &str) -> Vec<&'u Check> {
        let Some(facts) = u.facts.get(key) else { return Vec::new() };
        let x = u.expr(e);
        let root = key.split('.').next().unwrap_or(key);
        if root == "this" && !self.known_this(u, e) {
            return Vec::new();
        }
        let owner = |scope: ScopeId| self.owner_of(u, scope, root);
        let mut out = Vec::new();
        let mut in_force: Vec<&Fact> = facts.iter().filter(|f| f.from <= x.pos && x.pos < f.to && owner(f.scope) == owner(x.scope)).collect();
        in_force.sort_by_key(|f| f.from);
        for fact in in_force {
            let here = u.frame(x.block);
            let binds: &[Bind] = owner(x.scope).and_then(|s| u.scopes[s as usize].binds.get(root)).map_or(&[], |b| b);
            let rebound = binds.iter().any(|b| {
                let later = b.at > fact.since && (b.at <= x.pos || u.frame(b.block) != here || self.loops_back_since(u, b, x.block, fact.since));
                if b.foreign { !self.after_use(u, b, x, fact, root) } else { later }
            });
            let written = key != root && self.writes(u, key).any(|w| w.bind.at > fact.since && w.bind.at <= x.pos);
            if !rebound && !written {
                out.push(&fact.check);
            }
        }
        out
    }

    /// An assignment of a name of an outer function that cannot run between the test and the use: one of the same function
    /// stands before the test or after the use, and no loop brings it back; one of another function needs a call in between.
    fn after_use(&self, u: &Unit, b: &Bind, x: &Expr, fact: &Fact, root: &str) -> bool {
        let function = self.function_of(u, x.scope);
        let Some(owner) = self.owner_of(u, x.scope, root) else { return false };
        let same = u.assignments.get(&(owner, root.to_owned())).into_iter().flatten().any(|(at, from)| *at == b.at && self.function_of(u, *from) == function);
        if self.function_of(u, fact.scope) != function {
            return false;
        }
        let between = |pos: u32| fact.since <= pos && pos < x.pos;
        if !same {
            return !u.sites.iter().any(|s| between(s.bytes.0) && s.bytes.1 <= x.pos) && !u.exprs.iter().any(|e| matches!(e.kind, E::Await(_) | E::Yield) && between(e.pos));
        }
        let mut block = x.block;
        let looped = loop {
            let k = &u.blocks[block as usize];
            if k.kind == BlockKind::Loop && k.at >= fact.since {
                break true;
            }
            match k.parent.filter(|_| k.kind != BlockKind::Func) {
                Some(p) => block = p,
                None => break false,
            }
        };
        !looped && (x.pos < b.at || b.at <= fact.since)
    }

    /// The value where the test holds, and whether the test is about it in a way that is not read.
    fn checked(&self, u: &Rc<Unit>, check: &Check, value: V, env: &Env) -> (V, bool) {
        match check {
            Check::Is(classes, positive) => {
                let classes = join(classes.iter().map(|c| self.instance_of(&self.ex(u, *c, env))).collect());
                (if *positive { self.narrowed(&value, classes) } else { self.excluded(value, &classes) }, false)
            }
            Check::Guard(callee, place, positive) => match self.guarded(u, *callee, *place, env) {
                Some(Some((class, both))) => {
                    if *positive { (self.narrowed(&value, class), false) } else if both { (self.excluded(value, &class), false) } else { (value, false) }
                }
                Some(None) => (value, false),
                None => (value, true),
            },
            Check::Field(member, constant, positive) => {
                let parts = match &value {
                    V::Union(parts) => parts.clone(),
                    _ => return (value, false),
                };
                let (mut kept, mut unread) = (Vec::new(), false);
                for part in parts {
                    let constants = self.constants(&part, member);
                    unread |= constants.is_none();
                    let stays = constants.is_none_or(|all| if *positive { all.contains(constant) } else { !(all.len() == 1 && all[0] == *constant) });
                    if stays {
                        kept.push(part);
                    }
                }
                if kept.is_empty() { (value, true) } else { (join(kept), unread) }
            }
            Check::Has(member, is) => {
                let V::Union(parts) = &value else { return (value, false) };
                let (mut kept, mut unread) = (Vec::new(), false);
                for part in parts {
                    let names = self.member_names(part);
                    unread |= names.is_none();
                    if names.is_none_or(|names| names.iter().any(|n| n == member) == *is) {
                        kept.push(part.clone());
                    }
                }
                if kept.is_empty() { (value, true) } else { (join(kept), unread) }
            }
            Check::Typeof(word, is) => {
                let V::Union(parts) = &value else { return (value, false) };
                let object = |p: &V| !matches!(p, V::Prim | V::Null | V::Fn(..) | V::Func(_) | V::Class(_));
                let kept: Vec<V> = match word.as_str() {
                    "object" => parts.iter().filter(|p| object(p) == *is).cloned().collect(),
                    "function" => parts.iter().filter(|p| matches!(p, V::Fn(..) | V::Func(_) | V::Class(_)) == *is).cloned().collect(),
                    "undefined" => return (value, false),
                    // the primitives are not told apart
                    _ if *is => parts.iter().filter(|p| matches!(p, V::Prim)).cloned().collect(),
                    _ => return (value, false),
                };
                if kept.is_empty() { (value, true) } else { (join(kept), false) }
            }
            Check::Any(lists) => {
                let mut unread = false;
                let values: Vec<V> = lists.iter().map(|all| {
                    all.iter().fold(value.clone(), |v, check| {
                        let (v, doubt) = self.checked(u, check, v, env);
                        unread |= doubt;
                        v
                    })
                }).collect();
                (if values.iter().any(|v| matches!(v, V::Either(..))) { value } else { join(values) }, unread)
            }
            Check::Unread => (value, true),
        }
    }

    /// The class a function says its receiver or argument has when it gives true, and whether it also says it has not when it
    /// gives false. `Some(None)`: the function says nothing of a class; `None`: it is not read.
    #[allow(clippy::type_complexity)]
    fn guarded(&self, u: &Rc<Unit>, callee: ExprId, place: Option<usize>, env: &Env) -> Option<Option<(V, bool)>> {
        match self.ex(u, callee, env) {
            V::Func(f) => self.guard_of(&f, place),
            V::Native(..) | V::Prim => Some(None),
            // the method each class of a union declares again: all must say the same
            V::Union(parts) => {
                let mut said = parts.iter().map(|p| if let V::Func(f) = p { self.guard_of(f, place) } else { None });
                let first = said.next()??;
                let agree = |other: Option<Option<(V, bool)>>| match (&first, other) {
                    (Some((a, x)), Some(Some((b, y)))) => same(a, &b) && *x == y,
                    (None, Some(None)) => true,
                    _ => false,
                };
                if said.all(agree) { Some(first) } else { None }
            }
            _ => None,
        }
    }

    #[allow(clippy::type_complexity)]
    fn guard_of(&self, f: &FuncRef, place: Option<usize>) -> Option<Option<(V, bool)>> {
        if !f.headers.is_empty() {
            return None;
        }
        let func = f.unit.func(f.id);
        let Some(ret) = func.ret else { return Some(None) };
        let (class, both) = match &f.unit.types[ret as usize] {
            T::Is(None, ty) if place.is_none() => (*ty, true),
            T::Is(Some(name), ty) if place.is_some_and(|i| func.params.get(i).is_some_and(|p| p.name == *name)) => (*ty, true),
            T::Name { path, args, .. } if f.unit.lang == Lang::Python && matches!(path.last().map(String::as_str), Some("TypeGuard" | "TypeIs")) => {
                let first = usize::from(func.class.is_some() && !func.is_static);
                match (place, &args[..]) {
                    (Some(0), [ty]) if func.params.len() > first => (*ty, path.last().is_some_and(|l| l == "TypeIs")),
                    _ => return Some(None),
                }
            }
            _ => return Some(None),
        };
        match self.ty(&f.unit, class, &f.env) {
            V::Blocked | V::Unknown => None,
            v => Some(Some((v, both))),
        }
    }

    /// The constants a member of an object may be, from its written type or its only value.
    fn constants(&self, part: &V, member: &str) -> Option<Vec<String>> {
        let of_type = |u: &Rc<Unit>, t: TypeId| -> Option<Vec<String>> {
            let parts = if let T::Union(all) = &u.types[t as usize] { all.clone() } else { vec![t] };
            parts.into_iter().map(|t| match &u.types[t as usize] {
                T::Literal(text) => Some(text.clone()),
                T::Name { path, args, .. } if args.is_empty() && path.len() > 1 => Some(path.join(".")),
                _ => None,
            }).collect()
        };
        match part {
            V::Inst(c) => self.lineage(c).iter().find_map(|s| match s {
                Step::Class(k) => k.class().fields.get(member).map(|all| match &all[..] {
                    [Field { ty: Some(t), .. }] => of_type(&k.unit, *t),
                    // a TypeScript member without a written type may be any string
                    [Field { ty: None, value: Some(e), assigned: false, .. }] if k.unit.lang == Lang::Python && !k.unit.writes_by_member.contains_key(member) => {
                        let mut e = *e;
                        while let E::Same(inner) = k.unit.expr(e).kind {
                            e = inner;
                        }
                        match &k.unit.expr(e).kind {
                            E::Text(text) => Some(vec![text.clone()]),
                            E::Attr(..) => key_of(&k.unit, e).filter(|k| k.chars().next().is_some_and(char::is_uppercase)).map(|k| vec![k]),
                            _ => None,
                        }
                    }
                    _ => None,
                }),
                Step::Gap(..) => Some(None),
            }).flatten(),
            V::Struct(u, t, _) => match &u.types[*t as usize] {
                T::Object(members) => members.get(member).and_then(|t| of_type(u, *t)),
                _ => None,
            },
            V::Both(parts) => parts.iter().find_map(|p| self.constants(p, member)),
            _ => None,
        }
    }

    /// A condition around the use is about the object in a way that is not read.
    fn doubtful(&self, u: &Rc<Unit>, e: ExprId, env: &Env) -> bool {
        let mut at = e;
        while let E::Same(inner) = u.expr(at).kind {
            at = inner;
        }
        let Some(key) = key_of(u, at) else { return false };
        let base = match &u.expr(at).kind {
            E::Name(name) => self.name(u, u.expr(at).scope, name, Some((u.expr(at).pos, u.expr(at).block)), Want::Value, env).0,
            E::Attr(object, name) => self.attr_in(u, &self.ex(u, *object, env), name),
            _ => return false,
        };
        let mut value = base;
        self.in_force(u, at, &key).into_iter().any(|check| {
            let (v, doubt) = self.checked(u, check, value.clone(), env);
            value = v;
            doubt
        })
    }

    fn known_this(&self, u: &Unit, mut e: ExprId) -> bool {
        loop {
            match &u.expr(e).kind {
                E::Attr(o, _) => e = *o,
                E::Same(o) => e = *o,
                E::This(t) => return *t != This::Unknown,
                _ => return false,
            }
        }
    }

    fn narrowed(&self, base: &V, to: V) -> V {
        let below = |v: &V| match (v, &to) {
            (V::Inst(a), V::Inst(b)) => self.is_subclass(a, b),
            (V::Inst(a), V::Union(all)) => all.iter().any(|b| matches!(b, V::Inst(b) if self.is_subclass(a, b))),
            // `isinstance(x, (list, tuple))` keeps what the written type says of the elements
            (v, V::Union(all)) => all.iter().any(|b| same_kind(v, b)),
            (v, b) if same_kind(v, b) => true,
            _ => false,
        };
        match base {
            // the written type is already more precise
            V::Inst(_) | V::List(_) | V::Tuple(_) | V::Dict(..) if below(base) => base.clone(),
            V::Union(parts) | V::Either(parts, _) => {
                let kept: Vec<V> = parts.iter().filter(|p| below(p)).cloned().collect();
                if kept.is_empty() { to } else { join(kept) }
            }
            _ => to,
        }
    }

    fn excluded(&self, base: V, not: &V) -> V {
        let out: Vec<&V> = match not {
            V::Union(parts) => parts.iter().collect(),
            one => vec![one],
        };
        match base {
            V::Union(parts) | V::Either(parts, _) => join(parts.into_iter().filter(|p| !out.iter().any(|n| match (p, n) {
                (V::Inst(a), V::Inst(b)) => self.is_subclass(a, b),
                (p, n) => same_kind(p, n),
            })).collect()),
            other => other,
        }
    }

    pub(super) fn is_subclass(&self, a: &ClassRef, b: &ClassRef) -> bool {
        self.lineage(a).iter().any(|s| matches!(s, Step::Class(c) if c.is(b)))
    }

    /// The class and its supertypes in lookup order: depth first, the last occurrence of a shared base kept.
    pub(super) fn lineage(&self, class: &ClassRef) -> Vec<Step> {
        fn walk(s: &Scripts, c: &ClassRef, out: &mut Vec<Step>, depth: usize) {
            out.push(Step::Class(c.clone()));
            if depth > 24 {
                out.push(Step::Gap(None, false));
                return;
            }
            let env = c.env(None);
            for (base, args) in &c.class().bases {
                let v = s.as_class(s.called(s.ex(&c.unit, *base, &None)));
                match v {
                    V::Class(b) => {
                        let args: Vec<V> = args.iter().map(|a| s.ty(&c.unit, *a, &env)).collect();
                        walk(s, &ClassRef { args: Rc::new(args), ..b }, out, depth + 1);
                    }
                    V::Ext(name) => out.push(Step::Gap(Some(name), true)),
                    V::Foreign => out.push(Step::Gap(None, true)),
                    _ => out.push(Step::Gap(None, false)),
                }
            }
            for t in &c.class().base_types {
                match s.ty(&c.unit, *t, &env) {
                    V::Inst(b) => walk(s, &b, out, depth + 1),
                    V::Foreign | V::List(_) | V::Dict(..) | V::Iter(_) | V::Promise(_) => out.push(Step::Gap(None, true)),
                    _ => out.push(Step::Gap(None, false)),
                }
            }
            if c.class().open_bases {
                out.push(Step::Gap(None, false));
            }
        }
        let mut all = Vec::new();
        walk(self, class, &mut all, 0);
        let mut out: Vec<Step> = Vec::new();
        for step in all.into_iter().rev() {
            // a base outside the repository has one place too: the last
            let seen = match &step {
                Step::Class(c) => out.iter().any(|o| matches!(o, Step::Class(d) if d.is(c))),
                Step::Gap(Some(name), true) => out.iter().any(|o| matches!(o, Step::Gap(Some(other), true) if other == name)),
                Step::Gap(..) => false,
            };
            if !seen {
                out.push(step);
            }
        }
        out.reverse();
        out
    }

    /// The callable among the definitions of one name in a class: the one with a body, or the only header.
    pub(super) fn select(&self, class: &ClassRef, list: &[FuncId], is_static: Option<bool>, recv: &V) -> Option<V> {
        self.selected(class, list, is_static, recv, false)
    }

    /// The same; `accessor` gives a getter itself, not its value.
    fn selected(&self, class: &ClassRef, list: &[FuncId], is_static: Option<bool>, recv: &V, accessor: bool) -> Option<V> {
        let unit = &class.unit;
        let here: Vec<FuncId> = list.iter().copied().filter(|f| is_static.is_none_or(|s| unit.func(*f).is_static == s)).collect();
        let bodies: Vec<FuncId> = here.iter().copied().filter(|f| unit.func(*f).kind != FuncKind::Signature).collect();
        let headers: Vec<FuncId> = here.iter().copied().filter(|f| unit.func(*f).kind == FuncKind::Signature).collect();
        let id = match (&bodies[..], &headers[..]) {
            ([one], _) => *one,
            ([], [one]) => *one,
            ([], []) => return None,
            _ => return Some(V::Blocked),
        };
        let func = unit.func(id);
        let mut first = recv.clone();
        if let (true, V::Inst(c)) = (func.is_class_method, recv) {
            first = V::Class(c.clone());
        }
        let env = class.env(Some(((unit.id, id), first)));
        let headers = if bodies.is_empty() { Vec::new() } else { headers };
        let f = FuncRef { unit: unit.clone(), id, headers: Rc::new(headers), env, recv: Some(boxed(recv.clone())), direct: true };
        if func.is_property && !accessor {
            return Some(self.result(&f, unit, &[], &[], &None));
        }
        Some(V::Func(f))
    }

    pub(super) fn attr(&self, v: &V, name: &str) -> V {
        let accessor = self.accessor.take();
        match v {
            V::Blocked | V::Null => V::Blocked,
            V::Unknown => V::Unknown,
            V::Prim | V::Lit(_) => V::Prim,
            V::Foreign => V::Foreign,
            // the first that has the member; one that is not read may have it too
            V::Both(parts) => {
                let mut rest = V::Blocked;
                for p in parts {
                    match self.attr(p, name) {
                        V::Blocked => {}
                        v @ (V::Unknown | V::Foreign | V::Prim) => rest = if matches!(rest, V::Unknown) { rest } else { v },
                        v => return v,
                    }
                }
                rest
            }
            V::Ext(n) => V::Ext(format!("{n}.{name}").into()),
            V::Inst(c) => self.member(c, name, v, 0, false, accessor),
            V::Class(c) => {
                if c.unit.lang == Lang::Python && name == "__class__" {
                    return V::Blocked;
                }
                self.member(c, name, v, 0, true, accessor)
            }
            // `super().m` in Python: the first class after this one, in the order methods are looked up, that has the name
            // past a base that may have it, the scoped resolver decides
            V::Super(c, _, recv) if c.unit.lang == Lang::Python => {
                for step in self.lineage(c).iter().skip(1) {
                    match step {
                        Step::Class(k) => {
                            if let Some(list) = k.class().methods.get(name) {
                                return self.select(k, list, None, recv).unwrap_or(V::Unknown);
                            }
                            if k.unit.scopes[k.class().scope as usize].binds.contains_key(name) {
                                return V::Blocked;
                            }
                        }
                        Step::Gap(base, _) if self.may_declare(base.as_deref(), name, Lang::Python) => return V::Unknown,
                        Step::Gap(..) => {}
                    }
                }
                V::Unknown
            }
            V::Super(c, is_static, recv) => {
                let found = self.member(c, name, recv, 1, *is_static, false);
                match found {
                    V::Func(f) => V::Func(FuncRef { recv: Some(boxed(v.clone())), ..f }),
                    // a field is never read through `super`
                    _ => V::Blocked,
                }
            }
            V::Module(file, _) => match file {
                Some(file) => self.exported(file, name, Want::Value).0,
                None => V::Unknown,
            },
            V::Space(u, scope) => self.space_member(u, *scope, name, Want::Value).0,
            V::Object(u, o, env) => {
                let object = &u.objects[*o as usize];
                // the literal is changed afterwards, under whatever name
                let changed = [name, ANY_MEMBER].iter().flat_map(|m| u.writes_by_member.get(*m).into_iter().flatten()).any(|i| {
                    let w = &u.writes[*i];
                    if !matches!(self.ex(u, w.object, &None), V::Object(d, p, _) if d.path == u.path && p == *o) {
                        return false;
                    }
                    // the members of a literal are defaults: what an unread object or key puts over them is not told
                    let symbol = w.key.is_some_and(|k| matches!(self.ex(u, k, &None), V::Ext(key) if &*key == SYMBOL));
                    let over = w.member == ANY_MEMBER && !symbol && match w.from {
                        Some(from) => !matches!(self.ex(u, from, &None), V::Object(..)),
                        None => !matches!(self.bound_value(u, w.scope, &w.bind, &None), V::Null | V::Prim),
                    };
                    over || self.may_hide(u, w, name)
                });
                if changed {
                    return V::Blocked;
                }
                // `{ go() {}, ...options }`: the last one written stays
                let written = object.at.get(name).copied().unwrap_or(0);
                for (_, over) in object.over.iter().rev().filter(|(at, _)| *at > written && object.props.contains_key(name)) {
                    match self.covers(u, *over, name) {
                        Some(false) => {}
                        _ => return V::Blocked,
                    }
                }
                match object.props.get(name) {
                    Some(Prop::Func(f)) => {
                        let func = u.func(*f);
                        let r = FuncRef { unit: u.clone(), id: *f, headers: Rc::new(Vec::new()), env: env.clone(), recv: Some(boxed(v.clone())), direct: true };
                        if func.is_property && !accessor { self.result(&r, u, &[], &[], &None) } else { V::Func(r) }
                    }
                    // `module.exports = { f }` exports the function itself
                    Some(Prop::Value(e)) if self.is_whole(u, *o) => self.ex(u, *e, env),
                    Some(Prop::Value(e)) => held(self.ex(u, *e, env)),
                    // `{ ...a, ...b }`: the last one that brings the name
                    None => {
                        let whole = self.is_whole(u, *o);
                        for (_, over) in object.over.iter().rev() {
                            let Over::Spread(value) = over else { return V::Blocked };
                            match self.covers(u, *over, name) {
                                Some(true) => {
                                    let v = self.attr(&self.ex(u, *value, &None), name);
                                    return if whole { v } else { held(v) };
                                }
                                Some(false) => {}
                                None => return V::Blocked,
                            }
                        }
                        V::Blocked
                    }
                }
            }
            V::Struct(u, t, env) => match &u.types[*t as usize] {
                T::Object(members) => match members.get(name).map(|m| (self.ty(u, *m, env), matches!(u.types[*m as usize], T::Method(_)))) {
                    Some((V::Func(f), true)) => V::Func(FuncRef { recv: Some(boxed(v.clone())), ..f }),
                    Some((v, _)) => v,
                    None => V::Blocked,
                },
                T::Mapped(param, bound, ty) => {
                    let known = bound.and_then(|b| self.key_names(u, b, env, 0)).filter(|names| !names.is_empty());
                    if known.is_some_and(|names| !names.iter().any(|n| n == name)) {
                        return V::Blocked;
                    }
                    let (mut types, recv) = env.as_ref().map_or((Vec::new(), None), |e| (e.types.clone(), e.recv.clone()));
                    types.push((param.clone(), V::Lit(name.into())));
                    self.ty(u, *ty, &Some(Rc::new(EnvData { types, recv })))
                }
                _ => V::Blocked,
            },
            V::Rec(value) => (**value).clone(),
            V::Either(parts, _) => match join(parts.iter().map(|p| self.attr(p, name)).collect()) {
                V::Union(_) | V::Unknown => V::Blocked,
                v => v,
            },
            V::Union(parts) => {
                // checked code calls no method of the repository on a string or a number
                let checked = parts.iter().any(|p| matches!(p, V::Inst(c) if c.unit.lang == Lang::TypeScript)) && !super::library::of_primitives(name);
                let all: Vec<V> = parts.iter().filter(|p| !checked || !matches!(p, V::Prim)).map(|p| self.attr(p, name)).collect();
                if all.iter().any(|v| matches!(v, V::Blocked | V::Unknown)) { V::Unknown } else { join(all) }
            }
            V::List(_) | V::Iter(_) | V::Dict(..) | V::Tuple(_) | V::Promise(_) | V::Context(_) => V::Native(boxed(v.clone()), name.into()),
            V::Func(_) | V::Fn(..) | V::Native(..) => V::Blocked,
        }
    }

    /// The literal is the `module.exports` of the file.
    fn is_whole(&self, u: &Unit, o: ObjId) -> bool {
        let Some(mut at) = u.whole_export else { return false };
        while let E::Same(inner) = u.expr(at).kind {
            at = inner;
        }
        matches!(u.expr(at).kind, E::Object(x) if x == o)
    }

    /// `module.exports` is a function with members: what a call of the module runs.
    pub(super) fn called(&self, v: V) -> V {
        if let V::Module(Some(file), _) = &v {
            if let Some((u, whole)) = self.unit(file).and_then(|u| u.whole_export.filter(|_| u.lang != Lang::Python && !u.opaque_exports).map(|w| (u.clone(), w))) {
                return self.whole(&u, whole);
            }
        }
        v
    }

    /// Whether a spread or a computed key of a literal brings the property; `None` when it is not told.
    fn covers(&self, u: &Rc<Unit>, over: Over, name: &str) -> Option<bool> {
        match over {
            Over::Key(key) => match self.ex(u, key?, &None) {
                V::Ext(key) if &*key == SYMBOL || key.starts_with("Symbol.") => Some(false),
                _ => None,
            },
            Over::Spread(value) => match self.ex(u, value, &None) {
                V::Null | V::Prim => Some(false),
                V::Object(d, o, _) => {
                    let object = &d.objects[o as usize];
                    let told = object.over.iter().all(|(_, over)| self.covers(&d, *over, name) == Some(false));
                    (object.props.contains_key(name) || told).then(|| object.props.contains_key(name))
                }
                // the methods are on the prototype: only the fields are copied
                V::Inst(c) => {
                    let all = self.lineage(&c);
                    all.iter().all(|s| matches!(s, Step::Class(_))).then(|| all.iter().any(|s| matches!(s, Step::Class(k) if k.class().fields.contains_key(name))))
                }
                V::Module(Some(file), _) => {
                    let m = self.unit(&file)?;
                    (m.export_stars.is_empty() && !m.opaque_exports && m.whole_export.is_none()).then(|| m.exports.contains_key(name))
                }
                _ => None,
            },
        }
    }

    /// A member of an instance (or of the class itself), looked up from the `skip`-th step of the lineage.
    fn member(&self, class: &ClassRef, name: &str, recv: &V, skip: usize, is_static: bool, accessor: bool) -> V {
        let python = class.unit.lang == Lang::Python;
        let steps: Vec<Step> = self.lineage(class).into_iter().skip(skip).collect();
        let declares = |c: &ClassRef| {
            let k = c.class();
            let field = |f: &Field| !f.assigned && python && (!is_static || f.is_static) || !f.assigned && !python && f.is_static == is_static;
            k.methods.contains_key(name) && (python || k.methods[name].iter().any(|f| c.unit.func(*f).is_static == is_static))
                || k.fields.get(name).is_some_and(|all| all.iter().any(field))
        };
        // what an instance attribute may hold: every assignment of the hierarchy
        let without = self.without.take();
        let counts = |c: &ClassRef, f: &Field| without.is_none_or(|(unit, g)| c.unit.id != unit || f.func != Some(g));
        let several = steps.iter().map(|s| if let Step::Class(c) = s { c.class().fields.get(name).map_or(0, Vec::len) } else { 0 }).sum::<usize>() > 1;
        // a written type holds whatever the constructors assign
        let typed = steps.iter().any(|s| matches!(s, Step::Class(c) if c.class().fields.get(name).is_some_and(|all| all.iter().any(|f| f.ty.is_some()))));
        // where a constructor function runs the one of its base is not read
        let made = steps.iter().any(|s| matches!(s, Step::Class(c) if c.class().maker.is_some()));
        let dead = if several && !typed && !is_static && without.is_none() && !made {
            let key = (class.unit.id, class.id, name.to_owned());
            let known = self.replaced.borrow().get(&key).filter(|_| skip == 0).cloned();
            known.unwrap_or_else(|| {
                let found = Rc::new(self.replaced_fields(&steps, name));
                if skip == 0 {
                    self.replaced.borrow_mut().insert(key, found.clone());
                }
                found
            })
        } else {
            Rc::default()
        };
        let counts = |c: &ClassRef, f: &Field| counts(c, f) && !dead.iter().any(|d| std::ptr::eq(*d, f));
        let mut assigned: Vec<(&ClassRef, &Field)> = Vec::new();
        for step in &steps {
            if let Step::Class(c) = step {
                assigned.extend(c.class().fields.get(name).into_iter().flatten().filter(|f| f.assigned && (if python { !is_static || f.is_static } else { f.is_static == is_static }) && counts(c, f)).map(|f| (c, f)));
            }
        }
        let mut gap: Option<V> = None;
        for step in &steps {
            let c = match step {
                Step::Class(c) => c,
                Step::Gap(Some(base), _) if self.transparent(base, name) => continue,
                Step::Gap(base, _) if !assigned.is_empty() && (python || class.unit.lang == Lang::JavaScript && !self.may_declare(base.as_deref(), name, Lang::JavaScript)) => return self.given_outside(&steps, name, &assigned, self.field(name, &assigned, recv)),
                Step::Gap(base, outside) => {
                    // an unread TypeScript or JavaScript base may declare the field with another type
                    let unread = if *outside { V::Blocked } else { V::Unknown };
                    if !assigned.is_empty() || self.may_declare(base.as_deref(), name, class.unit.lang) {
                        return unread;
                    }
                    // the name keeps the link the next classes give
                    gap.get_or_insert(unread);
                    continue;
                }
            };
            if !declares(c) {
                if python {
                    if let Some(binds) = c.unit.scopes[c.class().scope as usize].binds.get(name) {
                        if let [Bind { kind: B::Class(inner), .. }] = binds[..] {
                            return V::Class(ClassRef { unit: c.unit.clone(), id: inner, args: Rc::new(Vec::new()) });
                        }
                        return V::Blocked;
                    }
                }
                continue;
            }
            let k = c.class();
            // in JavaScript a field of the object hides the method of the class, wherever it is written
            let hidden = !python && k.fields.get(name).is_some_and(|all| all.iter().any(|f| !f.assigned && f.is_static == is_static && f.value.is_some()));
            if let Some(list) = k.methods.get(name).filter(|_| !hidden) {
                let conflict = !assigned.is_empty() && !list.iter().any(|f| c.unit.func(*f).is_property);
                if conflict || python && k.fields.contains_key(name) && !k.fields[name].iter().all(|f| f.assigned) {
                    return V::Blocked;
                }
                if is_static && python && list.iter().any(|f| c.unit.func(*f).is_property) {
                    return V::Blocked;
                }
                if let Some(v) = self.selected(c, list, (!python).then_some(is_static), recv, accessor) {
                    // `A.m = f` in the module of the class, or of a class nearer to the object
                    let nearer = steps.iter().take_while(|s| !matches!(s, Step::Class(d) if d.is(c)));
                    let filled = !is_static && steps.iter().any(|s| matches!(s, Step::Class(d) if self.fills_member(d, name)));
                    let replaced = filled || nearer.filter_map(|s| if let Step::Class(d) = s { Some(d) } else { None }).chain([c]).any(|d| self.replaced_in(&d.unit, d, name, is_static, None));
                    return if replaced { V::Blocked } else { v };
                }
            }
            let mut fields: Vec<(&ClassRef, &Field)> = k.fields.get(name).into_iter().flatten().filter(|f| !f.assigned && (python || f.is_static == is_static) && counts(c, f)).map(|f| (c, f)).collect();
            // `Color.RED` of an enumeration is an instance of it
            if python && !fields.is_empty() && steps.iter().any(|s| matches!(s, Step::Gap(Some(b), _) if super::library::is_enum(b))) {
                return V::Inst(c.clone());
            }
            if python && !fields.is_empty() {
                if let V::Inst(d) = self.field(name, &fields, recv) {
                    if self.lineage(&d).iter().any(|s| matches!(s, Step::Class(k) if k.class().methods.contains_key("__get__"))) {
                        return self.described(&d, recv, is_static, !assigned.is_empty());
                    }
                }
            }
            if fields.iter().any(|(_, f)| f.ty.is_some()) {
                fields.retain(|(_, f)| f.ty.is_some());
                return match self.field(name, &fields, recv) {
                    // another function may take its place
                    V::Func(f) if f.direct && (!assigned.is_empty() || self.given_elsewhere(name, class)) => self.signature(V::Func(f)),
                    v => v,
                };
            }
            // the type of the initializer holds whatever the methods assign
            if let ([(_, Field { value: Some(_), .. })], false, Lang::TypeScript) = (&fields[..], assigned.is_empty(), c.unit.lang) {
                let v = self.field(name, &fields, recv);
                let other = |(c, f): &(&ClassRef, &Field)| f.value.is_some_and(|e| f.path.is_empty() && other_class(&v, &self.ex(&c.unit, e, &None)));
                if fixes_type(&v) && !assigned.iter().any(other) {
                    return v;
                }
            }
            fields.extend(assigned.iter().copied());
            return self.given_outside(&steps, name, &fields, self.field(name, &fields, recv));
        }
        if assigned.is_empty() { gap.unwrap_or(V::Blocked) } else { self.given_outside(&steps, name, &assigned, self.field(name, &assigned, recv)) }
    }

    /// What reading an attribute that holds a descriptor gives.
    fn described(&self, d: &ClassRef, recv: &V, is_static: bool, assigned: bool) -> V {
        let held = V::Inst(d.clone());
        // without `__set__` the attribute of the object comes first
        if assigned && !matches!(self.attr(&held, "__set__"), V::Func(_)) {
            return V::Blocked;
        }
        let V::Func(get) = self.attr(&held, "__get__") else { return V::Blocked };
        let unit = get.unit.clone();
        let (owner, instance) = match recv {
            V::Inst(c) | V::Class(c) => (V::Class(c.clone()), if is_static { V::Null } else { recv.clone() }),
            _ => return V::Blocked,
        };
        // the type parameters the construction left open, from the object and its class
        let names: Vec<String> = d.class().tparams.iter().zip(d.args.iter().map(Some).chain(std::iter::repeat(None)))
            .filter(|(_, given)| matches!(given, None | Some(V::Blocked | V::Unknown))).map(|(n, _)| n.clone()).collect();
        let of = |f: FuncId| -> V {
            let func = unit.func(f);
            let names: Vec<String> = names.iter().cloned().chain(self.variables(&unit, f)).collect();
            let mut found = Vec::new();
            for (p, v) in func.params.iter().skip(1).zip([&instance, &owner]) {
                if let Some(t) = p.ty {
                    self.unify(&unit, t, v, &names, &mut found, 0);
                }
            }
            let (mut types, r) = get.env.as_ref().map_or((Vec::new(), None), |e| (e.types.clone(), e.recv.clone()));
            types.extend(found);
            let env = Some(Rc::new(EnvData { types, recv: r }));
            match func.ret {
                Some(t) => self.ty(&unit, t, &env),
                None => self.result(&FuncRef { env, headers: Rc::new(Vec::new()), ..get.clone() }, &unit, &[], &[], &None),
            }
        };
        if get.headers.is_empty() {
            return of(get.id);
        }
        // the overload for the class takes `None` for the object
        let fits: Vec<FuncId> = get.headers.iter().copied().filter(|h| {
            let null = unit.func(*h).params.get(1).and_then(|p| p.ty).is_some_and(|t| matches!(unit.types[t as usize], T::Null));
            null == is_static
        }).collect();
        match fits[..] {
            [one] => of(one),
            _ => V::Blocked,
        }
    }

    /// `m.a = F()` written outside the class: another class of the repository in the attribute leaves it unproved
    ///. A TypeScript field keeps its type, and so does one with a written type.
    fn given_outside(&self, steps: &[Step], name: &str, fields: &[(&ClassRef, &Field)], v: V) -> V {
        let Some(Step::Class(class)) = steps.first() else { return v };
        if class.unit.lang == Lang::TypeScript || !matches!(v, V::Inst(_) | V::Either(..)) || fields.iter().any(|(_, f)| f.ty.is_some()) {
            return v;
        }
        let written = self.outside_writes(name);
        let other = written.iter().any(|(on, given, path)| steps.iter().any(|s| matches!(s, Step::Class(c) if c.is(on) && (is_test(&c.unit.path) || !is_test(path)))) && !same(given, &v));
        if other { V::Blocked } else { v }
    }

    /// The writes `x.name = C()` of the repository on an object of a known class, from outside its methods. Read once for every
    /// name: each file is loaded one more time at most.
    fn outside_writes(&self, name: &str) -> Vec<(ClassRef, V, Rc<str>)> {
        if self.outside.borrow().is_none() {
            // what is asked meanwhile is not kept
            *self.outside.borrow_mut() = Some((HashMap::new(), false));
            let steps = self.steps.get();
            let mut all: HashMap<String, Vec<(ClassRef, V, Rc<str>)>> = HashMap::new();
            let mut paths: Vec<&String> = self.nodes().keys().filter(|p| [".py", ".pyi", ".js", ".jsx", ".mjs", ".cjs"].iter().any(|e| p.ends_with(e))).collect();
            paths.sort_unstable();
            for path in paths {
                if std::fs::metadata(path).map_or(true, |m| m.len() > MAX_FILE_BYTES) || !std::fs::read(path).is_ok_and(|source| writes_attributes(&source)) {
                    continue;
                }
                let Some(u) = self.unit(path) else { continue };
                let from: Rc<str> = path.as_str().into();
                for w in u.writes.iter().filter(|w| !w.descriptor && w.member != ANY_MEMBER) {
                    if self.root_of(&u, w.object).is_some_and(|(object, _)| object) && !matches!(u.expr(w.object).kind, E::Attr(..)) {
                        continue;
                    }
                    self.steps.set(0);
                    let (V::Inst(on) | V::Class(on)) = self.ex(&u, w.object, &None) else { continue };
                    if let given @ V::Inst(_) = self.write_value(&u, w, &None) {
                        all.entry(w.member.clone()).or_default().push((on, given, from.clone()));
                    }
                }
            }
            self.steps.set(steps);
            *self.outside.borrow_mut() = Some((all, true));
        }
        let outside = self.outside.borrow();
        let Some((all, ready)) = &*outside else { return Vec::new() };
        if !ready {
            self.cut.set(true);
        }
        all.get(name).cloned().unwrap_or_default()
    }

    /// Some TypeScript file of the repository assigns a member of that name, from outside, on an object that may be of the class
    fn given_elsewhere(&self, name: &str, class: &ClassRef) -> bool {
        let files = self.assigned_names.get_or_init(|| {
            let mut all: HashMap<String, Vec<String>> = HashMap::new();
            for path in self.nodes().keys().filter(|p| [".ts", ".tsx", ".mts", ".cts"].iter().any(|e| p.ends_with(e))) {
                if std::fs::metadata(path).is_ok_and(|m| m.len() <= MAX_FILE_BYTES) {
                    if let Ok(source) = std::fs::read(path) {
                        let names: HashSet<&str> = written_attributes(&source).filter_map(|n| std::str::from_utf8(n).ok()).collect();
                        names.into_iter().for_each(|n| all.entry(n.to_owned()).or_default().push(path.clone()));
                    }
                }
            }
            all.values_mut().for_each(|v| v.sort());
            all
        });
        let Some(files) = files.get(name) else { return false };
        let known = self.assigned_on.borrow().get(name).cloned();
        let on = match known {
            Some(Some(on)) => on,
            // asked while it is read: nothing is kept
            Some(None) => {
                self.cut.set(true);
                return true;
            }
            None => {
                self.assigned_on.borrow_mut().insert(name.to_owned(), None);
                let steps = self.steps.get();
                let mut on = Vec::new();
                for path in files {
                    let Some(u) = self.unit(path) else {
                        on.push(None);
                        continue;
                    };
                    for w in u.writes_by_member.get(name).into_iter().flatten().map(|i| &u.writes[*i]) {
                        if matches!(u.expr(w.object).kind, E::This(_)) {
                            continue;
                        }
                        self.steps.set(0);
                        match self.ex(&u, w.object, &None) {
                            V::Ext(_) | V::Foreign | V::Prim | V::Null | V::Module(..) => {}
                            V::Inst(c) | V::Class(c) if !c.class().interface => on.push(Some(c)),
                            _ => on.push(None),
                        }
                    }
                }
                self.steps.set(steps);
                let on = Rc::new(on);
                self.assigned_on.borrow_mut().insert(name.to_owned(), Some(on.clone()));
                on
            }
        };
        on.iter().any(|c| c.as_ref().is_none_or(|c| self.is_subclass(c, class) || self.is_subclass(class, c)))
    }

    /// what a type that names a function says: its signature, never the function.
    pub(super) fn signature(&self, v: V) -> V {
        match v {
            V::Func(f) => {
                let params = f.unit.func(f.id).params.iter().map(|p| p.ty.map_or(V::Blocked, |t| self.ty(&f.unit, t, &f.env))).collect();
                let ret = self.result(&f, &f.unit.clone(), &[], &[], &None);
                V::Fn(Rc::new(params), boxed(ret))
            }
            V::Union(parts) => V::Union(parts.into_iter().map(|p| self.signature(p)).collect()),
            v => v,
        }
    }

    /// The value of an attribute from its declarations and assignments.
    fn field(&self, name: &str, all: &[(&ClassRef, &Field)], recv: &V) -> V {
        let typed: Vec<&(&ClassRef, &Field)> = all.iter().filter(|(_, f)| f.ty.is_some()).collect();
        let value = |c: &ClassRef, f: &Field| {
            // an attribute is read on the object: its own class arguments hold, not the caller's
            let env = c.env(None);
            let typed = f.ty.map(|t| self.ty(&c.unit, t, &env)).filter(|v| !matches!(v, V::Ext(_)));
            let v = match (typed, f.value) {
                // `run: (x: string) => void = (x) => …` is the function written there
                (Some(V::Fn(..)), Some(e)) if c.unit.lang == Lang::TypeScript && !f.assigned && matches!(c.unit.expr(e).kind, E::Func(_)) => match self.ex(&c.unit, e, &env) {
                    V::Func(f0) => V::Func(FuncRef { direct: true, recv: Some(boxed(recv.clone())), ..f0 }),
                    v => v,
                },
                (Some(v), _) => v,
                (None, Some(e)) => match self.ex(&c.unit, e, &env) {
                    V::Func(f0) => {
                        let own = matches!(c.unit.expr(e).kind, E::Func(_)) && !f.assigned;
                        V::Func(FuncRef { direct: own, recv: Some(boxed(recv.clone())), ..f0 })
                    }
                    v if self.starts_collection(&c.unit, e) => {
                        let suffix = format!(".{name}");
                        let puts: Vec<Growth> = c.unit.grown.iter().filter(|(k, _)| k.ends_with(&suffix) && k.matches('.').count() == 1).flat_map(|(_, all)| all)
                            .filter(|g| g.class == Some(c.id)).map(|g| g.how).collect();
                        self.with_growth(&c.unit, v, &puts, &env)
                    }
                    v => v,
                },
                (None, None) => V::Null,
            };
            self.along(&v, &f.path, c.unit.lang)
        };
        if !typed.is_empty() {
            return join(typed.iter().map(|(c, f)| value(c, f)).collect());
        }
        // different methods leave the attribute in an order nobody proves
        let mut writers = all.iter().filter(|(_, f)| f.assigned).map(|(c, f)| (&c.unit.path, c.id, f.func));
        let first = writers.next();
        let one = writers.all(|w| Some(w) == first);
        match assigned(all.iter().map(|(c, f)| value(c, f)).collect()) {
            V::Either(parts, _) => V::Either(parts, one),
            v => v,
        }
    }

    /// The part of a value a destructuring path names.
    pub(super) fn along(&self, v: &V, path: &[Sel], lang: Lang) -> V {
        let mut v = v.clone();
        for sel in path {
            v = match (sel, &v) {
                (Sel::Key(k), V::Rec(_) | V::Object(..) | V::Struct(..) | V::Inst(_) | V::Class(_) | V::Module(..) | V::Space(..) | V::Foreign | V::Prim | V::Unknown | V::Ext(_)) => self.attr(&v, k),
                (Sel::Key(_), _) => V::Blocked,
                (Sel::At(i), V::Tuple(items)) => items.get(*i).cloned().unwrap_or(V::Blocked),
                (Sel::At(_), V::Unknown) => V::Unknown,
                (Sel::At(_), v) => self.iterate_in(v, lang),
                (Sel::Rest, V::List(e) | V::Iter(e)) => V::List(e.clone()),
                (Sel::Rest, V::Unknown) => V::Unknown,
                (Sel::Rest, _) => V::Blocked,
            };
        }
        v
    }
}

/// An assignment gives an object of another class of the repository: which method runs is not told.
pub(super) fn other_class(v: &V, given: &V) -> bool {
    let class = |v: &V| if let V::Inst(c) = v { Some(c.clone()) } else { None };
    match (class(v), given) {
        (Some(a), V::Union(parts) | V::Either(parts, _)) => parts.iter().any(|p| class(p).is_some_and(|b| !a.is(&b))),
        (Some(a), given) => class(given).is_some_and(|b| !a.is(&b)),
        _ => false,
    }
}

/// A collection written without elements.
fn empty(v: &V) -> bool {
    match v {
        V::List(e) => matches!(**e, V::Null),
        V::Dict(k, e) => matches!((&**k, &**e), (V::Null, V::Null)),
        _ => false,
    }
}

/// Both are lists, tuples or mappings.
fn same_kind(a: &V, b: &V) -> bool {
    matches!((a, b), (V::List(_), V::List(_)) | (V::Tuple(_), V::Tuple(_)) | (V::Dict(..), V::Dict(..)))
}

/// The type of an initializer that later assignments cannot change.
pub(super) fn fixes_type(v: &V) -> bool {
    match v {
        V::Inst(_) | V::Prim => true,
        V::List(e) | V::Iter(e) | V::Promise(e) => fixes_type(e),
        V::Dict(_, e) => fixes_type(e),
        _ => false,
    }
}

/// The file has an assignment `x.name = …`, `x` not being the object of the method.
fn writes_attributes(source: &[u8]) -> bool {
    written_attributes(source).next().is_some()
}

/// The names of those assignments.
fn written_attributes(source: &[u8]) -> impl Iterator<Item = &[u8]> {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80;
    let back = |mut i: usize, keep: &dyn Fn(u8) -> bool| {
        while i > 0 && keep(source[i - 1]) {
            i -= 1;
        }
        i
    };
    source.iter().enumerate().filter(|(i, b)| **b == b'=' && *i > 0 && source.get(i + 1) != Some(&b'=')).filter_map(move |(i, _)| {
        let end = back(i, &|b| b == b' ');
        let start = back(end, &word);
        if start == end || start == 0 || source[start - 1] != b'.' {
            return None;
        }
        let object = back(start - 1, &|b| word(b) || b == b'.');
        (!matches!(&source[object..start - 1], b"self" | b"this" | b"cls")).then(|| &source[start..end])
    })
}

/// The file belongs to the tests: what it puts in an object does not tell what the program does.
fn is_test(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.split('/').any(|p| matches!(p, "test" | "tests" | "__tests__" | "testing" | "spec")) || name.starts_with("test_") || name == "conftest.py"
        || name.rsplit_once('.').is_some_and(|(stem, _)| stem.ends_with("_test") || stem.ends_with(".test") || stem.ends_with(".spec"))
}

/// The text of a name path (`x`, `self.x`, `this.a.b`).
pub(super) fn key_of(u: &Unit, e: ExprId) -> Option<String> {
    match &u.expr(e).kind {
        E::Name(n) => Some(n.clone()),
        E::This(_) => Some("this".into()),
        E::Same(inner) => key_of(u, *inner),
        E::Attr(o, n) => Some(format!("{}.{n}", key_of(u, *o)?)),
        _ => None,
    }
}

/// The function cannot take the arguments of a call. In checked TypeScript a method may leave out parameters the others have.
fn refuses(f: &FuncRef, args: &[Arg]) -> bool {
    if f.unit.lang == Lang::Python {
        return accepts(f, args) == Some(false);
    }
    let needed = f.unit.func(f.id).params.iter().filter(|p| !p.optional && p.star == Star::No).count();
    args.len() < needed && !args.iter().any(|a| a.spread)
}

/// Whether a Python function accepts the arguments of a call; `None` with unpacked arguments.
fn accepts(f: &FuncRef, args: &[Arg]) -> Option<bool> {
    if args.iter().any(|a| a.spread) {
        return None;
    }
    let func = f.unit.func(f.id);
    let bound = usize::from(f.unit.lang == Lang::Python && func.class.is_some() && !func.is_static);
    let params: Vec<&Param> = func.params.iter().skip(bound).collect();
    let slots: Vec<&&Param> = params.iter().filter(|p| p.star == Star::No && !p.keyword_only).collect();
    let positional = args.iter().filter(|a| a.keyword.is_none()).count();
    if positional > slots.len() && !params.iter().any(|p| p.star == Star::Args) {
        return Some(false);
    }
    let filled: Vec<&str> = slots.iter().take(positional).map(|p| p.name.as_str()).collect();
    let keywords: Vec<&str> = args.iter().filter_map(|a| a.keyword.as_deref()).collect();
    for k in &keywords {
        let named = params.iter().any(|p| p.star == Star::No && p.name == *k);
        if filled.contains(k) || !named && !params.iter().any(|p| p.star == Star::Kwargs) {
            return Some(false);
        }
    }
    Some(params.iter().filter(|p| p.star == Star::No).all(|p| p.optional || filled.contains(&p.name.as_str()) || keywords.contains(&p.name.as_str())))
}

/// The call expression of an open site: its byte range, its position, or the only call of its line.
fn locate(u: &Unit, site: &Json) -> Option<ExprId> {
    let number = |k: &str| site[k].as_u64().map(|v| v as u32);
    let unique = |mut found: Vec<&Site>| -> Option<ExprId> {
        found.dedup_by_key(|s| s.bytes);
        match found[..] {
            [one] => Some(one.expr),
            _ => None,
        }
    };
    if let (Some(start), Some(end)) = (number("startByte"), number("endByte")) {
        return unique(u.sites.iter().filter(|s| s.bytes == (start, end)).collect());
    }
    let (line, column) = (number("line")?, number("column")?);
    let end = (number("endLine")?, number("endColumn")?);
    unique(u.sites.iter().filter(|s| s.start == (line, column) && s.end == end).collect())
}

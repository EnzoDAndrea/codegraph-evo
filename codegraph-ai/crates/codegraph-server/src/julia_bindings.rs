// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Julia modules across
//! files. The file models (`julia_model` of the `julia_kind file` nodes) give contexts,
//! includes, definitions, imports, exports and openness; module instances follow the
//! static includes, names are looked up as Julia does (own bindings, implicit Core/Base,
//! `using` exports) and a call reaches a method only when its generic function has a
//! single static method in the repository that no open module can extend. Sites left
//! `module_scope` by the parser get an edge or their final reason.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_julia::model::{Arg, MPath, Model, Target};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
enum Inst {
    Main(usize),
    Mod(usize, usize),
}

#[derive(Clone, Debug)]
enum Entry {
    Submodule(Inst),
    /// kind of the definition, (file, def index)
    Def(String, (usize, usize)),
    Ref(MPath, String, bool),
    ModRef(MPath, bool),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum B {
    Module(Inst),
    External,
    Unresolved(&'static str),
    Value(Inst, String),
    Func(Inst, String),
    Type(Inst, String, (usize, usize)),
    Core(Inst, String),
    OpaqueExport(Inst, String),
}

impl B {
    fn key(&self) -> Option<(Inst, String, bool)> {
        match self {
            B::Func(i, n) => Some((*i, n.clone(), false)),
            B::Type(i, n, _) => Some((*i, n.clone(), true)),
            _ => None,
        }
    }
}

/// a type, for the choice among methods.
#[derive(Clone, PartialEq, Debug)]
enum T {
    Repo((usize, usize)),
    Builtin(String),
    Unknown,
}

/// The types of the literals with their supertypes, and those supertypes (they have no list: a value declared of one of
/// them may be of any type below).
const BUILTINS: &[(&str, &[&str])] = &[
    ("Int", &["Int64", "Signed", "Integer", "Real", "Number"]),
    ("Float64", &["AbstractFloat", "Real", "Number"]),
    ("Bool", &["Integer", "Real", "Number"]),
    ("String", &["AbstractString"]),
    ("Symbol", &["Any"]),
    ("Int64", &["Int", "Signed", "Integer", "Real", "Number"]),
    ("Signed", &[]),
    ("Integer", &[]),
    ("Real", &[]),
    ("Number", &[]),
    ("AbstractFloat", &[]),
    ("AbstractString", &[]),
];

const CYCLE: B = B::Unresolved("cycle");

#[derive(Default)]
struct Table {
    own: HashMap<String, Vec<Entry>>,
    usings: Vec<MPath>,
    exports: HashSet<String>,
    open: bool,
}

pub(crate) enum Resolution {
    Edge((usize, usize), &'static str),
    Unresolved(&'static str, Option<String>),
}

pub(crate) struct Resolver {
    files: Vec<String>,
    models: Vec<Model>,
    inc_target: BTreeMap<(usize, usize), usize>,
    roots: BTreeSet<usize>,
    top: HashMap<String, Inst>,
    ambiguous_top: HashSet<String>,
    top_labels: HashMap<Inst, String>,
    ctx_insts: HashMap<(usize, usize), BTreeSet<Inst>>,
    tables: Option<HashMap<Inst, Table>>,
    empty: Table,
    memo: HashMap<(Inst, String), B>,
    active: HashMap<(Inst, String), usize>,
    low: usize,
    open_targets: Vec<(Inst, (usize, usize))>,
    methods: Option<(HashMap<(Inst, String, bool), Vec<(usize, usize)>>, HashSet<String>)>,
    taint: Option<(HashSet<Inst>, HashSet<(Inst, String, bool)>, bool, HashSet<String>)>,
    /// the registered Julia versions of each file (`None`: no usable list), computed on demand.
    file_versions: std::cell::RefCell<HashMap<usize, Option<Vec<String>>>>,
    /// wrapping macro uses proven transparent (opaque `(file, index)` ⇒ macro definition).
    proven: BTreeMap<(usize, usize), (usize, usize)>,
    /// definitions under a macro use not proven transparent; out of tables and methods.
    disabled: HashSet<(usize, usize)>,
}

/// posixpath.normpath of `base/rel`; `None` for absolute `rel` or a path above the root.
fn norm(base: &str, rel: &str) -> Option<String> {
    if rel.starts_with('/') {
        return None;
    }
    let joined = if base.is_empty() { rel.to_string() } else { format!("{base}/{rel}") };
    let absolute = joined.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for p in joined.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            _ => parts.push(p),
        }
    }
    let p = parts.join("/");
    let p = if absolute { format!("/{p}") } else if p.is_empty() { ".".to_string() } else { p };
    if p.starts_with("..") {
        None
    } else {
        Some(p)
    }
}

/// the `name` a package's `Project.toml` (or `JuliaProject.toml`) declares in its top-level table.
fn project_name(dir: &str) -> Option<String> {
    ["Project.toml", "JuliaProject.toml"].iter().find_map(|file| {
        let text = std::fs::read_to_string(std::path::Path::new(dir).join(file)).ok()?;
        text.lines()
            .map(str::trim)
            .take_while(|l| !l.starts_with('['))
            .find_map(|l| {
                let (key, value) = l.split_once('=')?;
                (key.trim() == "name").then(|| value.trim().trim_matches('"').to_owned())
            })
    })
}

fn dirname(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

/// the `julia` entry of the `[compat]` table of a `Project.toml` text (empty when there is none).
fn compat_julia(text: &str) -> String {
    let mut table = String::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            table = line.trim_matches(|c| c == '[' || c == ']').trim().to_owned();
            continue;
        }
        if table != "compat" {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            if key.trim().trim_matches('"') == "julia" {
                return value.trim().trim_matches('"').to_owned();
            }
        }
    }
    String::new()
}

impl Resolver {
    pub(crate) fn new(mut files: Vec<(String, Model)>) -> Resolver {
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let (files, models): (Vec<String>, Vec<Model>) = files.into_iter().unzip();
        let mut r = Resolver {
            files,
            models,
            inc_target: BTreeMap::new(),
            roots: BTreeSet::new(),
            top: HashMap::new(),
            ambiguous_top: HashSet::new(),
            top_labels: HashMap::new(),
            ctx_insts: HashMap::new(),
            tables: None,
            empty: Table::default(),
            memo: HashMap::new(),
            active: HashMap::new(),
            low: usize::MAX,
            open_targets: Vec::new(),
            methods: None,
            taint: None,
            file_versions: Default::default(),
            proven: BTreeMap::new(),
            disabled: HashSet::new(),
        };
        r.resolve_include_files();
        r.prove_wrappers();
        r
    }

    /// the largest self-consistent set of wrapping macro uses whose macro resolves, with the
    /// others opaque, to one untainted transparent repository macro; starts from all and drops failures until stable.
    fn prove_wrappers(&mut self) {
        let wrapped: Vec<(usize, usize)> = (0..self.models.len())
            .flat_map(|f| self.models[f].opaque.iter().enumerate().filter(|(_, o)| o.wrapper.is_some()).map(move |(k, _)| (f, k)))
            .collect();
        let mut assumed: BTreeSet<(usize, usize)> = wrapped.iter().copied().collect();
        let mut first = true;
        loop {
            self.proven = assumed.iter().map(|&w| (w, (usize::MAX, usize::MAX))).collect();
            self.disabled = (0..self.models.len())
                .flat_map(|f| {
                    let assumed = &assumed;
                    self.models[f].defs.iter().enumerate().filter(move |(_, d)| d.wrappers.iter().any(|&k| !assumed.contains(&(f, k)))).map(move |(i, _)| (f, i))
                })
                .collect();
            if first {
                self.compute_instances();
                first = false;
            } else {
                self.tables = None;
                self.methods = None;
                self.taint = None;
                self.open_targets.clear();
                self.reset_memo();
                self.settle();
            }
            if wrapped.is_empty() {
                self.proven.clear();
                return;
            }
            let mut kept = BTreeMap::new();
            for &(f, k) in &assumed {
                let o = &self.models[f].opaque[k];
                let (ctx, path) = (o.ctx, o.wrapper.clone().unwrap());
                if let Resolution::Edge((tf, ti), _) = self.resolve_site(f, ctx, &path, None) {
                    let d = &self.models[tf].defs[ti];
                    if d.kind == "macro" && d.transparent && !self.disabled.contains(&(tf, ti)) {
                        kept.insert((f, k), (tf, ti));
                    }
                }
            }
            if kept.len() == assumed.len() {
                self.proven = kept;
                return;
            }
            assumed = kept.into_keys().collect();
        }
    }

    /// the registered Julia versions of file `f`: the `[compat] julia` of the nearest
    /// `Project.toml`/`JuliaProject.toml` that declares one, from the file's directory up to the directory common to
    /// all the files; none declared ⇒ every registered version; unreadable or no registered version ⇒ `None`.
    fn versions_of(&self, f: usize) -> Option<Vec<String>> {
        if let Some(found) = self.file_versions.borrow().get(&f) {
            return found.clone();
        }
        let root = self
            .files
            .iter()
            .map(|p| dirname(p).to_owned())
            .reduce(|a, d| a.split('/').zip(d.split('/')).take_while(|(x, y)| x == y).map(|(x, _)| x).collect::<Vec<_>>().join("/"))
            .unwrap_or_default();
        let mut dir = dirname(&self.files[f]).to_owned();
        let mut spec = None;
        loop {
            for file in ["Project.toml", "JuliaProject.toml"] {
                if spec.is_some() {
                    break;
                }
                if let Ok(text) = std::fs::read_to_string(std::path::Path::new(&dir).join(file)) {
                    let found = compat_julia(&text);
                    if !found.is_empty() {
                        spec = Some(found);
                    }
                }
            }
            if spec.is_some() || dir.len() <= root.len() || !dir.starts_with(&root) {
                break;
            }
            dir = dirname(&dir).to_owned();
        }
        let versions = match spec {
            None => Some(codegraph_julia::base_exports::versions()),
            Some(spec) => codegraph_julia::base_exports::versions_for_compat(&spec).filter(|v| !v.is_empty()),
        };
        self.file_versions.borrow_mut().insert(f, versions.clone());
        versions
    }

    /// `module` (`Core`/`Base`, not in the repository) exports `name` in a Julia version of the file
    /// of `inst`, or that is not known.
    fn may_export(&self, module: &str, inst: Inst, name: &str) -> bool {
        let (Inst::Main(f) | Inst::Mod(f, _)) = inst;
        match self.versions_of(f) {
            Some(versions) => codegraph_julia::base_exports::exported_by(module, &versions, name),
            None => true,
        }
    }

    // --- include targets ------------------------------------------------------------------
    fn resolve_include_files(&mut self) {
        let index: HashMap<&str, usize> = self.files.iter().enumerate().map(|(i, f)| (f.as_str(), i)).collect();
        for (f, m) in self.models.iter().enumerate() {
            for (i, inc) in m.includes.iter().enumerate() {
                if let Some(t) = norm(dirname(&self.files[f]), &inc.path).and_then(|t| index.get(t.as_str()).copied()) {
                    self.inc_target.insert((f, i), t);
                }
            }
        }
        loop {
            let targeted: HashSet<usize> = self.inc_target.values().copied().collect();
            let roots: Vec<usize> = (0..self.files.len()).filter(|f| !targeted.contains(f)).collect();
            let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
            for (&(f, _), &t) in &self.inc_target {
                children.entry(f).or_default().push(t);
            }
            let mut reach: HashMap<usize, BTreeSet<usize>> = HashMap::new();
            for &r in &roots {
                let (mut stack, mut seen) = (vec![r], HashSet::from([r]));
                while let Some(x) = stack.pop() {
                    reach.entry(x).or_default().insert(r);
                    for &y in children.get(&x).map(Vec::as_slice).unwrap_or(&[]) {
                        if seen.insert(y) {
                            stack.push(y);
                        }
                    }
                }
            }
            let mut added = Vec::new();
            for (f, m) in self.models.iter().enumerate() {
                for (i, inc) in m.includes.iter().enumerate() {
                    if self.inc_target.contains_key(&(f, i)) {
                        continue;
                    }
                    let cands: BTreeSet<usize> = reach
                        .get(&f)
                        .into_iter()
                        .flatten()
                        .filter_map(|&r| norm(dirname(&self.files[r]), &inc.path))
                        .filter_map(|c| index.get(c.as_str()).copied())
                        .collect();
                    if cands.len() == 1 {
                        added.push(((f, i), *cands.iter().next().unwrap()));
                    }
                }
            }
            if added.is_empty() {
                break;
            }
            self.inc_target.extend(added);
        }
        let targeted: HashSet<usize> = self.inc_target.values().copied().collect();
        self.roots = (0..self.files.len()).filter(|f| !targeted.contains(f)).collect();
    }

    // --- instances --------------------------------------------------------------------------
    fn compute_instances(&mut self) {
        let unique_root = |suffix: &str| -> Option<usize> {
            let found: Vec<usize> = self.roots.iter().copied().filter(|&f| self.files[f] == suffix || self.files[f].ends_with(&format!("/{suffix}"))).collect();
            if found.len() == 1 {
                Some(found[0])
            } else {
                None
            }
        };
        if let Some(boot) = unique_root("base/boot.jl") {
            self.top.insert("Core".into(), Inst::Main(boot));
        }
        if let Some(bc) = unique_root("base/Base_compiler.jl") {
            let tops: Vec<usize> = self.top_contexts(bc, "Base");
            if tops.len() == 1 {
                self.top.insert("Base".into(), Inst::Mod(bc, tops[0]));
            }
        }
        let mut packages: BTreeMap<String, Vec<Inst>> = BTreeMap::new();
        for &f in &self.roots {
            let parts: Vec<&str> = self.files[f].split('/').collect();
            let n = parts.len();
            // `P/src/P.jl`; also `<dir>/src/P.jl` when `<dir>/Project.toml` declares `name = "P"`
            // (a repository cloned as `P.jl`, or checked out under another directory name)
            let declared = |stem: &str| n >= 2 && project_name(&parts[..n - 2].join("/")).as_deref() == Some(stem);
            let stem = parts[n - 1].strip_suffix(".jl").unwrap_or("");
            if n >= 2 && parts[n - 2] == "src" && !stem.is_empty() && ((n >= 3 && parts[n - 3] == stem) || declared(stem)) {
                let name = stem.to_string();
                let tops = self.top_contexts(f, &name);
                if tops.len() == 1 {
                    packages.entry(name).or_default().push(Inst::Mod(f, tops[0]));
                }
            }
        }
        for (name, insts) in packages {
            if self.top.contains_key(&name) {
                continue;
            }
            if insts.len() == 1 {
                self.top.insert(name, insts[0]);
            } else {
                self.ambiguous_top.insert(name);
            }
        }
        self.top_labels = self.top.iter().map(|(k, v)| (*v, k.clone())).collect();
        self.settle();
    }

    fn settle(&mut self) {
        let mut prev: Option<HashMap<(usize, usize), BTreeSet<Inst>>> = None;
        for _ in 0..20 {
            self.build_ctx_insts();
            self.build_tables();
            if prev.as_ref() == Some(&self.ctx_insts) {
                break;
            }
            prev = Some(self.ctx_insts.clone());
        }
    }

    fn top_contexts(&self, f: usize, name: &str) -> Vec<usize> {
        self.models[f].contexts.iter().enumerate().filter(|(_, c)| c.parent == Some(0) && c.name.as_deref() == Some(name)).map(|(i, _)| i).collect()
    }

    fn build_ctx_insts(&mut self) {
        let mut incoming: HashMap<usize, Vec<(usize, usize, Target)>> = HashMap::new();
        for (&(f, i), &t) in &self.inc_target {
            let inc = &self.models[f].includes[i];
            incoming.entry(t).or_default().push((f, inc.ctx, inc.into.clone()));
        }
        let mut done: HashMap<(usize, usize), BTreeSet<Inst>> = HashMap::new();
        let mut resolving: HashSet<usize> = HashSet::new();
        let has_tables = self.tables.is_some();
        for f in 0..self.files.len() {
            for c in 0..self.models[f].contexts.len() {
                if self.insts(f, c, &incoming, &mut done, &mut resolving, has_tables).is_none() {
                    done.insert((f, c), BTreeSet::new());
                }
            }
        }
        // files that include each other from inside a module (`a.jl`: `module A; include("b.jl")`, `b.jl`: `include("a.jl")`) make the
        // module its own parent: Julia never ends loading them, no module of theirs is known
        let around = |inst: Inst| -> Option<Inst> {
            let Inst::Mod(f, c) = inst else { return None };
            let outer = done.get(&(f, self.models[f].contexts[c].parent?))?;
            outer.iter().next().copied().filter(|_| outer.len() == 1)
        };
        let endless: Vec<usize> = (0..self.files.len())
            .filter(|f| {
                let mut seen = HashSet::new();
                let mut at = done.get(&(*f, 0)).filter(|s| s.len() == 1).and_then(|s| s.iter().next().copied());
                while let Some(inst) = at {
                    if !seen.insert(inst) {
                        return true;
                    }
                    at = around(inst);
                }
                false
            })
            .collect();
        for f in endless {
            done.insert((f, 0), BTreeSet::new());
        }
        self.ctx_insts = done;
    }

    fn insts(
        &mut self,
        f: usize,
        c: usize,
        incoming: &HashMap<usize, Vec<(usize, usize, Target)>>,
        done: &mut HashMap<(usize, usize), BTreeSet<Inst>>,
        resolving: &mut HashSet<usize>,
        has_tables: bool,
    ) -> Option<BTreeSet<Inst>> {
        if let Some(s) = done.get(&(f, c)) {
            return Some(s.clone());
        }
        if c != 0 {
            let s = BTreeSet::from([Inst::Mod(f, c)]);
            done.insert((f, c), s.clone());
            return Some(s);
        }
        if self.roots.contains(&f) {
            let s = BTreeSet::from([Inst::Main(f)]);
            done.insert((f, 0), s.clone());
            return Some(s);
        }
        if resolving.contains(&f) {
            return None;
        }
        resolving.insert(f);
        let mut out = BTreeSet::new();
        let mut unknown = false;
        for (g, gc, into) in incoming.get(&f).cloned().unwrap_or_default() {
            let src = self.insts(g, gc, incoming, done, resolving, has_tables);
            let Some(src) = src.filter(|s| !s.is_empty()) else {
                unknown = true;
                continue;
            };
            for s in src {
                if matches!(&into, Target::Word(w) if w == "current") {
                    out.insert(s);
                } else {
                    let r = if has_tables { self.mpath_binding(&into, s) } else { None };
                    match r {
                        Some(B::Module(m)) => {
                            out.insert(m);
                        }
                        _ => unknown = true,
                    }
                }
            }
        }
        resolving.remove(&f);
        let s = if unknown { BTreeSet::new() } else { out };
        done.insert((f, 0), s.clone());
        Some(s)
    }

    fn unique_inst(&self, f: usize, c: usize) -> Option<Inst> {
        let s = self.ctx_insts.get(&(f, c))?;
        if s.len() == 1 {
            s.iter().next().copied()
        } else {
            None
        }
    }

    fn parent(&self, inst: Inst) -> Option<Inst> {
        match inst {
            Inst::Main(_) => None,
            Inst::Mod(f, c) => self.unique_inst(f, self.models[f].contexts[c].parent?),
        }
    }

    fn bare(&self, inst: Inst) -> bool {
        if Some(&inst) == self.top.get("Core") {
            return true;
        }
        match inst {
            Inst::Mod(f, c) => self.models[f].contexts[c].bare,
            Inst::Main(_) => false,
        }
    }

    fn inst_name(&self, inst: Inst) -> String {
        if let Some(l) = self.top_labels.get(&inst) {
            return l.clone();
        }
        match inst {
            Inst::Main(_) => "Main".into(),
            Inst::Mod(f, c) => self.models[f].contexts[c].name.clone().unwrap_or_default(),
        }
    }

    fn label(&self, inst: Inst) -> String {
        if let Some(l) = self.top_labels.get(&inst) {
            return l.clone();
        }
        match inst {
            Inst::Main(f) => format!("Main({})", self.files[f]),
            Inst::Mod(f, c) => {
                let name = self.models[f].contexts[c].name.clone().unwrap_or_default();
                let prefix = match self.parent(inst) {
                    Some(p) => self.label(p),
                    None => format!("?({}:{c})", self.files[f]),
                };
                format!("{prefix}.{name}")
            }
        }
    }

    // --- tables -------------------------------------------------------------------------------
    fn table(&self, inst: Inst) -> &Table {
        self.tables.as_ref().and_then(|t| t.get(&inst)).unwrap_or(&self.empty)
    }

    fn reset_memo(&mut self) {
        self.memo.clear();
        self.active.clear();
        self.low = usize::MAX;
    }

    fn build_tables(&mut self) {
        let mut tables: HashMap<Inst, Table> = HashMap::new();
        self.reset_memo();
        for (f, m) in self.models.iter().enumerate() {
            for c in 0..m.contexts.len() {
                for &inst in self.ctx_insts.get(&(f, c)).into_iter().flatten() {
                    for (c2, ctx2) in m.contexts.iter().enumerate() {
                        if ctx2.parent == Some(c) {
                            tables.entry(inst).or_default().own.entry(ctx2.name.clone().unwrap_or_default()).or_default().push(Entry::Submodule(Inst::Mod(f, c2)));
                        }
                    }
                }
            }
            for (i, d) in m.defs.iter().enumerate() {
                if matches!(d.kind.as_str(), "callable" | "local") || d.qual.is_some() || self.disabled.contains(&(f, i)) {
                    continue;
                }
                for &inst in self.ctx_insts.get(&(f, d.ctx)).into_iter().flatten() {
                    tables.entry(inst).or_default().own.entry(d.name.clone().unwrap_or_default()).or_default().push(Entry::Def(d.kind.clone(), (f, i)));
                }
            }
            for imp in &m.imports {
                for &inst in self.ctx_insts.get(&(f, imp.ctx)).into_iter().flatten() {
                    add_import(tables.entry(inst).or_default(), imp);
                }
            }
            for e in &m.exports {
                for &inst in self.ctx_insts.get(&(f, e.ctx)).into_iter().flatten() {
                    tables.entry(inst).or_default().exports.extend(e.names.iter().cloned());
                }
            }
        }
        let mut open_targets = Vec::new();
        for (f, m) in self.models.iter().enumerate() {
            for (k, o) in m.opaque.iter().enumerate() {
                if self.proven.contains_key(&(f, k)) {
                    continue;
                }
                for &inst in self.ctx_insts.get(&(f, o.ctx)).into_iter().flatten() {
                    open_targets.push((inst, (f, k)));
                }
            }
        }
        for &(inst, (f, k)) in &open_targets {
            if matches!(&self.models[f].opaque[k].target, Target::Word(w) if w == "current") {
                tables.entry(inst).or_default().open = true;
            }
        }
        self.tables = Some(tables);
        self.open_targets = open_targets;
        let mut named = Vec::new();
        for &(inst, (f, k)) in &self.open_targets.clone() {
            let o = &self.models[f].opaque[k];
            if o.reason == "eval" && matches!(o.target, Target::Path(_)) {
                let target = o.target.clone();
                if let Some(B::Module(m)) = self.mpath_binding(&target, inst) {
                    named.push(m);
                }
            }
        }
        let tables = self.tables.as_mut().unwrap();
        for inst in named {
            tables.entry(inst).or_default().open = true;
        }
        self.reset_memo();
    }

    // --- module paths ---------------------------------------------------------------------------
    fn import_module(&mut self, path: &MPath, inst: Option<Inst>) -> B {
        if path.names.is_empty() {
            return B::Unresolved("invalid");
        }
        let mut cur;
        let rest: &[String];
        if path.dots == 0 {
            let first = &path.names[0];
            if let Some(&t) = self.top.get(first) {
                cur = B::Module(t);
            } else if self.ambiguous_top.contains(first) {
                return B::Unresolved("ambiguous");
            } else if first == "Main" && inst.is_some() {
                let mut top = inst.unwrap();
                while let Some(p) = self.parent(top) {
                    top = p;
                }
                cur = if matches!(top, Inst::Main(_)) { B::Module(top) } else { B::Unresolved("unknown_module") };
            } else {
                return B::External;
            }
            rest = &path.names[1..];
        } else {
            let Some(mut cur_i) = inst else { return B::Unresolved("unknown_module") };
            for _ in 0..path.dots - 1 {
                match self.parent(cur_i) {
                    Some(p) => cur_i = p,
                    None => return B::Unresolved("unknown_module"),
                }
            }
            cur = B::Module(cur_i);
            rest = &path.names[..];
        }
        for n in rest {
            let B::Module(m) = cur else {
                return if matches!(cur, B::External | B::Unresolved(_)) { cur } else { B::Unresolved("not_module") };
            };
            cur = self.lookup(m, n);
        }
        match cur {
            B::Module(_) | B::External | B::Unresolved(_) => cur,
            _ => B::Unresolved("not_module"),
        }
    }

    fn mpath_binding(&mut self, path: &Target, inst: Inst) -> Option<B> {
        let names = match path {
            Target::Word(w) if w == "current" => return Some(B::Module(inst)),
            Target::Path(p) => p.names.clone(),
            _ => return None,
        };
        let mut cur = B::Module(inst);
        for n in &names {
            let B::Module(m) = cur else { return None };
            cur = self.lookup(m, n);
        }
        Some(cur)
    }

    // --- lookup ---------------------------------------------------------------------------------
    fn resolve_ref(&mut self, e: &Entry, inst: Inst) -> B {
        match e {
            Entry::Submodule(i) => B::Module(*i),
            Entry::ModRef(path, _) => self.import_module(path, Some(inst)),
            Entry::Ref(path, name, _) => match self.import_module(path, Some(inst)) {
                B::Module(m) => self.lookup(m, name),
                other => other,
            },
            Entry::Def(..) => unreachable!(),
        }
    }

    fn own_binding(&mut self, inst: Inst, name: &str) -> Option<B> {
        let entries = self.table(inst).own.get(name).cloned().unwrap_or_default();
        if entries.is_empty() {
            return None;
        }
        let refs: Vec<&Entry> = entries.iter().filter(|e| !matches!(e, Entry::Def(..))).collect();
        let defs: Vec<(&str, (usize, usize))> =
            entries.iter().filter_map(|e| if let Entry::Def(k, d) = e { (k != "globaldecl").then_some((k.as_str(), *d)) } else { None }).collect();
        let mut resolved = Vec::new();
        for e in refs {
            let r = self.resolve_ref(e, inst);
            if r != CYCLE {
                resolved.push((e, r));
            }
        }
        if resolved.is_empty() && defs.is_empty() {
            let decl = entries.iter().any(|e| matches!(e, Entry::Def(k, _) if k == "globaldecl"));
            return if decl { Some(B::Value(inst, name.to_string())) } else { None };
        }
        if !resolved.is_empty() {
            let res: HashSet<&B> = resolved.iter().map(|(_, r)| r).collect();
            if res.len() > 1 {
                return Some(B::Unresolved("ambiguous"));
            }
            let r = (*res.iter().next().unwrap()).clone();
            if defs.is_empty() {
                return Some(r);
            }
            let extendable = resolved.iter().all(|(e, _)| matches!(e, Entry::Ref(_, _, true) | Entry::ModRef(_, true)));
            if extendable && defs.iter().all(|(k, _)| matches!(*k, "method" | "decl" | "macro")) {
                return Some(r);
            }
            return Some(B::Unresolved("ambiguous"));
        }
        let kinds: BTreeSet<&str> = defs.iter().map(|(k, _)| *k).collect();
        if kinds.contains("type") {
            let types: Vec<(usize, usize)> = defs.iter().filter(|(k, _)| *k == "type").map(|(_, d)| *d).collect();
            if kinds.iter().any(|k| !matches!(*k, "type" | "method" | "decl")) || types.len() > 1 {
                return Some(B::Unresolved("ambiguous"));
            }
            return Some(B::Type(inst, name.to_string(), types[0]));
        }
        if kinds.iter().all(|k| matches!(*k, "const" | "global")) {
            // `const D = A.B` is the module, type or function `A.B`
            if let [(_, (f, i))] = defs[..] {
                if let Some(path) = self.models[f].defs[i].alias.clone() {
                    match self.walk(inst, &path) {
                        found @ (B::Module(_) | B::Type(..) | B::Func(..)) => return Some(found),
                        _ => {}
                    }
                }
            }
            return Some(B::Value(inst, name.to_string()));
        }
        if kinds.iter().any(|k| matches!(*k, "const" | "global")) {
            return Some(B::Unresolved("ambiguous"));
        }
        Some(B::Func(inst, name.to_string()))
    }

    /// A reference reaching a key being resolved is a cycle; results that depended on a
    /// key in progress (other than themselves) are not memoized, so every result is a
    /// function of its key only.
    fn lookup(&mut self, inst: Inst, name: &str) -> B {
        let key = (inst, name.to_string());
        if let Some(r) = self.memo.get(&key) {
            return r.clone();
        }
        if let Some(&d) = self.active.get(&key) {
            self.low = self.low.min(d);
            return CYCLE;
        }
        let depth = self.active.len();
        self.active.insert(key.clone(), depth);
        let saved = self.low;
        self.low = depth + 1;
        let r = self.lookup_uncached(inst, name);
        self.active.remove(&key);
        if self.low > depth {
            self.memo.insert(key, r.clone());
        }
        self.low = saved.min(self.low);
        r
    }

    fn lookup_uncached(&mut self, inst: Inst, name: &str) -> B {
        if let Some(own) = self.own_binding(inst, name) {
            return own;
        }
        if name == self.inst_name(inst) {
            return B::Module(inst);
        }
        if name == "Core" {
            if let Some(&c) = self.top.get("Core") {
                return B::Module(c);
            }
        }
        if name == "Base" && !self.bare(inst) {
            if let Some(&b) = self.top.get("Base") {
                return B::Module(b);
            }
        }
        if Some(&inst) == self.top.get("Core") {
            return B::Core(inst, name.to_string());
        }
        if self.table(inst).open {
            return B::Unresolved("opaque_module");
        }
        let mut paths = Vec::new();
        if Some(&inst) != self.top.get("Core") {
            paths.push(MPath { dots: 0, names: vec!["Core".into()] });
        }
        if !self.bare(inst) && Some(&inst) != self.top.get("Base") {
            paths.push(MPath { dots: 0, names: vec!["Base".into()] });
        }
        paths.extend(self.table(inst).usings.iter().cloned());
        let mut providers: HashSet<B> = HashSet::new();
        let mut external = false;
        for path in paths {
            let B::Module(u) = self.import_module(&path, Some(inst)) else {
                // Core/Base outside the repository export a closed, versioned list of names
                let implicit = path.dots == 0 && path.names.len() == 1 && matches!(path.names[0].as_str(), "Core" | "Base");
                if !implicit || self.may_export(&path.names[0], inst, name) {
                    external = true; // exports not known
                }
                continue;
            };
            if u == inst {
                continue;
            }
            if self.table(u).exports.contains(name) {
                let mut b = self.lookup(u, name);
                if matches!(b, B::Unresolved(_)) {
                    b = B::OpaqueExport(u, name.to_string());
                }
                providers.insert(b);
            }
        }
        if providers.iter().any(|b| matches!(b, B::OpaqueExport(..))) {
            return B::Unresolved("opaque_module");
        }
        if providers.len() > 1 {
            return B::Unresolved("ambiguous");
        }
        if let Some(b) = providers.into_iter().next() {
            if external {
                return B::Unresolved("external_using");
            }
            return b;
        }
        if external {
            B::External
        } else {
            B::Unresolved("undefined")
        }
    }

    // --- methods and taint ------------------------------------------------------------------------
    fn compute_methods(&mut self) {
        if self.methods.is_some() {
            return;
        }
        let mut meth: HashMap<(Inst, String, bool), Vec<(usize, usize)>> = HashMap::new();
        let mut unattributed = HashSet::new();
        for f in 0..self.models.len() {
            for i in 0..self.models[f].defs.len() {
                let d = self.models[f].defs[i].clone();
                if (d.kind != "method" && d.kind != "macro") || self.disabled.contains(&(f, i)) {
                    continue;
                }
                let name = d.name.clone().unwrap_or_default();
                let insts: Vec<Inst> = self.ctx_insts.get(&(f, d.ctx)).into_iter().flatten().copied().collect();
                if insts.is_empty() {
                    unattributed.insert(name);
                    continue;
                }
                for inst in insts {
                    let b = match &d.qual {
                        None => self.lookup(inst, &name),
                        Some(q) => match self.mpath_binding(&Target::Path(MPath { dots: 0, names: q.clone() }), inst) {
                            Some(B::Module(m)) => self.lookup(m, &name),
                            _ => B::Unresolved("q"),
                        },
                    };
                    if let Some(key) = b.key() {
                        meth.entry(key).or_default().push((f, i));
                    } else if matches!(b, B::Unresolved(_)) {
                        unattributed.insert(name.clone());
                    }
                }
            }
        }
        self.methods = Some((meth, unattributed));
    }

    fn compute_taint(&mut self) {
        if self.taint.is_some() {
            return;
        }
        let (mut owners, mut names, mut everything, mut dyn_names) = (HashSet::new(), HashSet::new(), false, HashSet::new());
        let open: Vec<Inst> = self.tables.as_ref().unwrap().iter().filter(|(_, t)| t.open).map(|(i, _)| *i).collect();
        for inst in open {
            owners.insert(inst);
            let refs: Vec<Entry> =
                self.table(inst).own.values().flatten().filter(|e| matches!(e, Entry::Ref(_, _, true))).cloned().collect();
            for e in refs {
                if let Some(key) = self.resolve_ref(&e, inst).key() {
                    names.insert(key);
                }
            }
        }
        for &(inst, (f, k)) in &self.open_targets.clone() {
            let o = self.models[f].opaque[k].clone();
            match &o.target {
                Target::Word(w) if w == "dynamic" => everything = true,
                Target::Name { name } => {
                    dyn_names.insert(name.clone());
                }
                Target::Path(_) if o.reason == "def" => match self.mpath_binding(&o.target, inst) {
                    Some(B::Module(m)) => {
                        owners.insert(m);
                    }
                    _ => everything = true,
                },
                _ => {}
            }
        }
        for (f, m) in self.models.iter().enumerate() {
            for (k, o) in m.opaque.iter().enumerate() {
                if self.proven.contains_key(&(f, k)) {
                    continue;
                }
                if self.ctx_insts.get(&(f, o.ctx)).is_none_or(|s| s.is_empty()) && matches!(o.reason.as_str(), "def" | "eval" | "macro") {
                    everything = true;
                }
            }
        }
        self.compute_methods();
        let unattributed = &self.methods.as_ref().unwrap().1;
        dyn_names.extend(unattributed.iter().cloned());
        self.taint = Some((owners, names, everything, dyn_names));
    }

    fn is_tainted(&self, key: &(Inst, String, bool)) -> bool {
        let (owners, names, everything, unattributed) = self.taint.as_ref().unwrap();
        *everything || owners.contains(&key.0) || names.contains(key) || unattributed.contains(&key.1)
    }

    // --- sites ----------------------------------------------------------------------------------
    pub(crate) fn file_index(&self, path: &str) -> Option<usize> {
        self.files.binary_search_by(|f| f.as_str().cmp(path)).ok()
    }

    /// What a dotted path names in a module.
    fn walk(&mut self, inst: Inst, path: &[String]) -> B {
        let Some((first, rest)) = path.split_first() else { return B::Unresolved("undefined") };
        rest.iter().fold(self.lookup(inst, first), |b, n| match b {
            B::Module(m) => self.lookup(m, n),
            B::External | B::Unresolved(_) => b,
            _ => B::Unresolved("property"),
        })
    }

    /// the type a path names in a module.
    fn type_at(&mut self, inst: Inst, path: &[String]) -> T {
        match self.walk(inst, path) {
            B::Type(_, _, d) => T::Repo(d),
            B::External | B::Core(..) | B::Unresolved(_) if path.len() == 1 && BUILTINS.iter().any(|(n, _)| *n == path[0]) => T::Builtin(path[0].clone()),
            _ => T::Unknown,
        }
    }

    /// the runtime type of a value, when the source proves it: a literal, a construction, or a value
    /// declared of a type that has no subtypes.
    fn type_of(&mut self, inst: Inst, value: &Arg, depth: usize) -> T {
        let found = match value {
            Arg::Literal(name) => return T::Builtin(name.clone()),
            Arg::Any => return T::Unknown,
            Arg::Typed(path) => self.type_at(inst, path),
            Arg::Call(path) => match self.walk(inst, path) {
                B::Type(_, _, d) => T::Repo(d),
                B::Func(owner, name) if depth < 8 => {
                    self.compute_taint();
                    let key = (owner, name, false);
                    let methods = self.methods.as_ref().unwrap().0.get(&key).cloned().unwrap_or_default();
                    match methods[..] {
                        [(f, i)] if !self.is_tainted(&key) => {
                            let d = &self.models[f].defs[i];
                            match (d.returns.clone(), self.unique_inst(f, d.ctx)) {
                                (Some(value), Some(at)) => return self.type_of(at, &value, depth + 1),
                                _ => T::Unknown,
                            }
                        }
                        _ => T::Unknown,
                    }
                }
                _ => T::Unknown,
            },
        };
        match &found {
            T::Repo((f, i)) if self.models[*f].defs[*i].tkind.as_deref() == Some("struct") => found,
            T::Builtin(name) if BUILTINS.iter().any(|(n, up)| n == name && !up.is_empty()) => found,
            _ => T::Unknown,
        }
    }

    /// whether a parameter of a type takes a value: `Some(None)` never, `Some(Some(n))` always, `n`
    /// steps above its type, `None` not known.
    fn accepts(&mut self, param: &T, value: &T) -> Option<Option<usize>> {
        if *value == T::Unknown || *param == T::Unknown {
            return None;
        }
        if let (T::Builtin(p), T::Builtin(v)) = (param, value) {
            let up = BUILTINS.iter().find(|(n, _)| n == v)?.1;
            return Some(if p == v { Some(0) } else { up.iter().position(|u| u == p).map(|i| i + 1) });
        }
        // a value of the language is of no type of the repository
        let T::Repo(start) = value else { return Some(None) };
        let mut current = *start;
        for steps in 0..32 {
            if *param == T::Repo(current) {
                return Some(Some(steps));
            }
            let d = self.models[current.0].defs[current.1].clone();
            let Some(up) = d.supertype else { return Some(None) };
            let next = self.unique_inst(current.0, d.ctx).map_or(T::Unknown, |i| self.type_at(i, &up));
            match next {
                T::Repo(n) => current = n,
                T::Builtin(name) => {
                    let above = BUILTINS.iter().find(|(n, _)| *n == name).map_or(&[][..], |(_, up)| up);
                    return match param {
                        T::Builtin(p) if *p == name => Some(Some(steps + 1)),
                        T::Builtin(p) => above.iter().position(|u| u == p).map(|i| Some(steps + 2 + i)).or(Some(None)),
                        _ => Some(None),
                    };
                }
                // a struct has no subtypes: a parameter of that type takes no other value
                T::Unknown => match param {
                    T::Repo((f, i)) if self.models[*f].defs[*i].tkind.as_deref() == Some("struct") => return Some(None),
                    _ => return None,
                },
            }
        }
        None
    }

    /// the method Julia runs among those of a function: the only one that can take the arguments, or
    /// the most specific one when the types of all of them are known.
    fn dispatch(&mut self, methods: &[(usize, usize)], args: &[Arg], inst: Inst) -> Option<(usize, usize)> {
        let values: Vec<T> = args.iter().map(|a| self.type_of(inst, a, 0)).collect();
        let mut possible: Vec<((usize, usize), Option<Vec<usize>>)> = Vec::new();
        'method: for &(f, i) in methods {
            let d = self.models[f].defs[i].clone();
            let params = d.params?;
            let least = params.iter().filter(|p| !p.optional && !p.splat).count();
            let most = if params.last().is_some_and(|p| p.splat) { usize::MAX } else { params.len() };
            if args.len() < least || args.len() > most {
                continue;
            }
            let at = self.unique_inst(f, d.ctx);
            let mut ranks = Some(Vec::new());
            for (k, value) in values.iter().enumerate() {
                let param = &params[k.min(params.len() - 1)];
                let rank = match &param.ty {
                    None => Some(Some(usize::MAX)),
                    Some(path) => {
                        let ty = at.map_or(T::Unknown, |at| if path.is_empty() { T::Unknown } else { self.type_at(at, path) });
                        self.accepts(&ty, value)
                    }
                };
                match rank {
                    Some(None) => continue 'method,
                    Some(Some(rank)) => {
                        if let Some(r) = &mut ranks {
                            r.push(rank);
                        }
                    }
                    None => ranks = None,
                }
            }
            possible.push(((f, i), ranks));
        }
        if let [(one, _)] = possible[..] {
            return Some(one);
        }
        let ranked: Vec<((usize, usize), Vec<usize>)> = possible.into_iter().map(|(m, r)| Some((m, r?))).collect::<Option<_>>()?;
        let best: Vec<(usize, usize)> = ranked.iter()
            .filter(|(m, r)| ranked.iter().all(|(o, s)| o == m || (r.iter().zip(s).all(|(a, b)| a <= b) && r != s)))
            .map(|(m, _)| *m).collect();
        if let [one] = best[..] { Some(one) } else { None }
    }

    /// every macro around a call returns its argument unchanged.
    fn transparent(&mut self, f: usize, ctx: usize, via: &[Vec<String>]) -> bool {
        via.iter().all(|path| match self.resolve_site(f, ctx, path, None) {
            Resolution::Edge((tf, ti), _) => {
                let d = &self.models[tf].defs[ti];
                d.kind == "macro" && d.transparent && !self.disabled.contains(&(tf, ti))
            }
            Resolution::Unresolved(..) => false,
        })
    }

    pub(crate) fn resolve_site(&mut self, f: usize, ctx: usize, callee: &[String], args: Option<&[Arg]>) -> Resolution {
        let Some(inst) = self.unique_inst(f, ctx) else { return Resolution::Unresolved("unknown_module", None) };
        let mut cur = self.lookup(inst, &callee[0]);
        for n in &callee[1..] {
            match cur {
                B::Module(m) => cur = self.lookup(m, n),
                B::External | B::Unresolved(_) => break,
                _ => return Resolution::Unresolved("property", None),
            }
        }
        match cur {
            B::External => Resolution::Unresolved("external", None),
            B::Unresolved(r) => Resolution::Unresolved(r, None),
            B::Value(..) | B::Module(_) => Resolution::Unresolved("value", None),
            B::Core(..) => Resolution::Unresolved("builtin", None),
            B::Type(_, _, d) => Resolution::Edge(d, "julia_type_v1"),
            B::OpaqueExport(..) => Resolution::Unresolved("opaque_module", None),
            B::Func(owner, name) => {
                self.compute_taint();
                let key = (owner, name.clone(), false);
                let ms = self.methods.as_ref().unwrap().0.get(&key).cloned().unwrap_or_default();
                let function = format!("{}.{name}", self.label(owner));
                if ms.len() == 1 && !self.is_tainted(&key) {
                    Resolution::Edge(ms[0], "julia_method_v1")
                } else if let Some(one) = args.filter(|_| ms.len() > 1 && !self.is_tainted(&key)).and_then(|args| self.dispatch(&ms, args, inst)) {
                    Resolution::Edge(one, "julia_dispatch_v1")
                } else {
                    Resolution::Unresolved("dispatch", Some(function))
                }
            }
        }
    }

    pub(crate) fn path(&self, f: usize) -> &str {
        &self.files[f]
    }
}

fn add_import(t: &mut Table, imp: &codegraph_julia::model::Import) {
    let module = &imp.module;
    let ext = imp.kind == "import";
    match &imp.names {
        None => {
            let alias = imp.alias.clone().unwrap_or_else(|| module.names.last().unwrap().clone());
            if module.dots == 1 && module.names == [alias.clone()] {
                // `using .X`: the binding X already exists
            } else if module.names.len() == 1 || imp.kind == "using" {
                t.own.entry(alias).or_default().push(Entry::ModRef(module.clone(), ext));
            } else {
                let parent = MPath { dots: module.dots, names: module.names[..module.names.len() - 1].to_vec() };
                t.own.entry(alias).or_default().push(Entry::Ref(parent, module.names.last().unwrap().clone(), ext));
            }
            if imp.kind == "using" {
                t.usings.push(module.clone());
            }
        }
        Some(names) => {
            for n in names {
                let alias = n.alias.clone().unwrap_or_else(|| n.path.last().unwrap().clone());
                if n.path.len() == 1 {
                    t.own.entry(alias).or_default().push(Entry::Ref(module.clone(), n.path[0].clone(), ext));
                } else {
                    let mut sub = module.clone();
                    sub.names.extend(n.path[..n.path.len() - 1].iter().cloned());
                    t.own.entry(alias).or_default().push(Entry::Ref(sub, n.path.last().unwrap().clone(), ext));
                }
            }
        }
    }
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let mut files = Vec::new();
    let mut def_nodes: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut callers = Vec::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if p.get_string("language") != Some("julia") {
            continue;
        }
        let Some(path) = p.get_string("path") else { continue };
        if node.node_type == NodeType::Class && p.get_string("julia_kind") == Some("file") {
            if let Some(model) = p.get_string("julia_model").and_then(|m| serde_json::from_str::<Model>(m).ok()) {
                files.push((path.to_string(), model));
            }
        }
        // `function f end` declarations are never call targets.
        if let Some(def) = p.get_int("julia_def").filter(|_| p.get_bool("is_signature") != Some(true)) {
            def_nodes.insert((path.to_string(), def as usize), id);
        }
        if p.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if files.is_empty() {
        return;
    }
    let mut resolver = Resolver::new(files);
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let Some(path) = node.properties.get_string("path").map(str::to_owned) else { continue };
        let Some(f) = resolver.file_index(&path) else { continue };
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        // the body of a definition under an unproven macro may be rewritten by the macro
        let wrapped = node.properties.get_int("julia_def").is_some_and(|d| resolver.disabled.contains(&(f, d as usize)));
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("module_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let callee: Vec<String> = site["julia_callee"].as_array().map(|v| v.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            let ctx = site["ctx"].as_u64().unwrap_or(0) as usize;
            if callee.is_empty() {
                site["reason"] = "invalid".into();
                remaining.push(site);
                continue;
            }
            if wrapped {
                site["reason"] = "macro_wrapped".into();
                remaining.push(site);
                continue;
            }
            // an argument of a macro runs as written only when the macro returns it unchanged
            let via: Vec<Vec<String>> = serde_json::from_value(site["julia_via"].clone()).unwrap_or_default();
            if !via.is_empty() && !resolver.transparent(f, ctx, &via) {
                site["reason"] = "macro_argument".into();
                remaining.push(site);
                continue;
            }
            let args: Option<Vec<Arg>> = serde_json::from_value(site["julia_args"].clone()).unwrap_or_default();
            let local = site["julia_local_def"].as_u64().map(|d| Resolution::Edge((f, d as usize), "julia_local_v1"));
            match local.unwrap_or_else(|| resolver.resolve_site(f, ctx, &callee, args.as_deref())) {
                Resolution::Unresolved(reason, function) => {
                    site["reason"] = reason.into();
                    if let Some(function) = function {
                        site["julia_function"] = function.into();
                    }
                    remaining.push(site);
                }
                Resolution::Edge((tf, ti), resolver_name) => {
                    let Some(&target) = def_nodes.get(&(resolver.path(tf).to_string(), ti)) else {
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
                        .with("call_site_kind", site["kind"].as_str().unwrap_or("").to_owned())
                        .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
                    for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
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
    import_symbols(graph, &mut resolver, &def_nodes);
    macro_annotations(graph, &resolver, &def_nodes);
}

/// `References` from a definition to each repository macro proven transparent that wraps it,
/// recomputed on every pass.
fn macro_annotations(graph: &mut CodeGraph, resolver: &Resolver, def_nodes: &HashMap<(String, usize), NodeId>) {
    const RESOLVER: &str = "julia_annotation_v1";
    let stale: Vec<_> = graph.iter_edges().filter(|(_, e)| e.properties.get_string("resolver") == Some(RESOLVER)).map(|(id, _)| id).collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let mut edges: BTreeSet<(NodeId, NodeId, String, String)> = BTreeSet::new();
    for (&(f, k), &(tf, ti)) in &resolver.proven {
        let Some(&target) = def_nodes.get(&(resolver.files[tf].clone(), ti)) else { continue };
        let binding = resolver.models[tf].defs[ti].name.clone().unwrap_or_default();
        for (i, d) in resolver.models[f].defs.iter().enumerate() {
            if !d.wrappers.contains(&k) || resolver.disabled.contains(&(f, i)) {
                continue;
            }
            let Some(&source) = def_nodes.get(&(resolver.files[f].clone(), i)) else { continue };
            let element = if d.kind == "type" { "type" } else { "function" };
            edges.insert((source, target, binding.clone(), element.to_owned()));
        }
    }
    for (source, target, binding, element) in edges {
        let props = PropertyMap::new()
            .with("resolver", RESOLVER)
            .with("resolved_by", "julia_annotation")
            .with("resolution_status", "resolved_static")
            .with("binding", binding)
            .with("annotated_elements", vec![element]);
        let _ = graph.add_edge(source, target, EdgeType::References, props);
    }
}

/// `using M: f`, `import M: f [as g]`, `import M.f` with `M` a module of the
/// repository ⇒ `Imports` from the file to the unique definition of `f` (a type with one definition, or a function
/// with one static method no open module extends), one edge per file and target, recomputed on every pass.
fn import_symbols(graph: &mut CodeGraph, resolver: &mut Resolver, def_nodes: &HashMap<(String, usize), NodeId>) {
    const RESOLVER: &str = "julia_import_symbol_v1";
    let stale: Vec<_> = graph.iter_edges().filter(|(_, e)| e.properties.get_string("resolver") == Some(RESOLVER)).map(|(id, _)| id).collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let file_nodes: HashMap<String, NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::CodeFile && n.properties.get_string("language") == Some("julia"))
        .filter_map(|(id, n)| n.properties.get_string("path").map(|p| (p.to_owned(), id)))
        .collect();
    let mut edges: BTreeSet<(NodeId, NodeId, String)> = BTreeSet::new();
    for f in 0..resolver.models.len() {
        let Some(&file) = file_nodes.get(&resolver.files[f]) else { continue };
        for imp in resolver.models[f].imports.clone() {
            let mut refs: Vec<(MPath, String)> = Vec::new();
            match &imp.names {
                Some(names) => {
                    for n in names {
                        let Some(last) = n.path.last() else { continue };
                        let mut module = imp.module.clone();
                        module.names.extend(n.path[..n.path.len() - 1].iter().cloned());
                        refs.push((module, last.clone()));
                    }
                }
                None if imp.kind == "import" && imp.module.names.len() > 1 => {
                    let mut parent = imp.module.clone();
                    let last = parent.names.pop().unwrap();
                    refs.push((parent, last));
                }
                None => {}
            }
            let Some(inst) = resolver.unique_inst(f, imp.ctx) else { continue };
            for (module, name) in refs {
                let B::Module(m) = resolver.import_module(&module, Some(inst)) else { continue };
                let definition = match resolver.lookup(m, &name) {
                    B::Type(_, _, d) => Some(d),
                    B::Func(owner, function) => {
                        resolver.compute_taint();
                        let key = (owner, function, false);
                        let methods = resolver.methods.as_ref().unwrap().0.get(&key).cloned().unwrap_or_default();
                        (methods.len() == 1 && !resolver.is_tainted(&key)).then(|| methods[0])
                    }
                    _ => None,
                };
                let Some((tf, ti)) = definition else { continue };
                if let Some(&target) = def_nodes.get(&(resolver.files[tf].clone(), ti)) {
                    edges.insert((file, target, imp.kind.clone()));
                }
            }
        }
    }
    let mut seen = HashSet::new();
    for (file, target, kind) in edges {
        if seen.insert((file, target)) {
            let props = PropertyMap::new().with("resolver", RESOLVER).with("resolved_by", "julia_import_symbol").with("julia_import", kind);
            let _ = graph.add_edge(file, target, EdgeType::Imports, props);
        }
    }
}

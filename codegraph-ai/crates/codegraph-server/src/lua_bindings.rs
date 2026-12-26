// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Lua calls across files.
//! The facts of every file (`lua_model` of the CodeFile nodes) give locals, field writes,
//! returned module tables and escapes; a call left `lua_scope` by the parser reaches a
//! local function never reassigned, or the only function written to a field of a module
//! table whose aliases never escape; otherwise it gets its reason. Modules are found from
//! the repository root, the common directory of the indexed files. Rules mirror
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_lua::model::{Base, Call, Init, Local, Model, Path as LPath, Write};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

type Key = (usize, usize);

pub(crate) enum Res {
    /// (file, function start)
    Edge(Key, &'static str),
    Unresolved(&'static str),
}

pub(crate) struct Resolver {
    files: Vec<(String, Model)>,
    index: HashMap<String, usize>,
    root: String,
    locals: HashMap<Key, Local>,
    reassigned: Vec<HashMap<usize, usize>>,
    escapes: Vec<HashSet<usize>>,
    table_of: HashMap<Key, Key>,
    defs: HashMap<(Key, String), Vec<(usize, Write)>>,
    tainted: HashSet<Key>,
    /// the class tables whose objects get a field, by the name of the field: it hides the method
    object_fields: HashMap<String, HashSet<Key>>,
    /// The names of the functions written to a value of unknown class: it may be an object of any
    loose: HashSet<String>,
    /// The objects given another metatable, and the class tables a method of which does that to its receiver
    remade: HashSet<Key>,
    unstable: HashSet<Key>,
}

/// Common directory of the paths ("" when they share none).
fn common_dir(paths: &[String]) -> String {
    let mut prefix: Option<Vec<&str>> = None;
    for p in paths {
        let dirs: Vec<&str> = p.split('/').collect();
        let dirs = &dirs[..dirs.len().saturating_sub(1)];
        prefix = Some(match prefix {
            None => dirs.to_vec(),
            Some(pre) => pre.iter().zip(dirs).take_while(|(a, b)| a == b).map(|(a, _)| *a).collect(),
        });
    }
    let p = prefix.unwrap_or_default().join("/");
    if p.is_empty() {
        p
    } else {
        format!("{p}/")
    }
}

impl Resolver {
    pub(crate) fn new(mut files: Vec<(String, Model)>, all_paths: &[String]) -> Resolver {
        files.retain(|(_, m)| !m.syntax_error);
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let root = common_dir(all_paths);
        let index = files.iter().enumerate().map(|(i, (p, _))| (p.clone(), i)).collect();
        let mut locals = HashMap::new();
        let mut reassigned = Vec::new();
        let mut escapes = Vec::new();
        for (f, (_, m)) in files.iter().enumerate() {
            for l in &m.locals {
                locals.insert((f, l.pos), l.clone());
            }
            let mut r = HashMap::new();
            for p in &m.reassigned {
                *r.entry(*p).or_insert(0) += 1;
            }
            reassigned.push(r);
            escapes.push(m.escapes.iter().copied().collect());
        }
        let mut res = Resolver {
            files,
            index,
            root,
            locals,
            reassigned,
            escapes,
            table_of: HashMap::new(),
            defs: HashMap::new(),
            tainted: HashSet::new(),
            object_fields: HashMap::new(),
            loose: HashSet::new(),
            remade: HashSet::new(),
            unstable: HashSet::new(),
        };
        for f in 0..res.files.len() {
            let positions: Vec<usize> = res.files[f].1.locals.iter().map(|l| l.pos).collect();
            for pos in positions {
                let mut seen = HashSet::new();
                if let Some(t) = res.table((f, pos), &mut seen) {
                    res.table_of.insert((f, pos), t);
                }
            }
        }
        // a table stored in a field gives names to other locals, and those more fields
        for _ in 0..4 {
            res.read_writes();
            if !res.name_members() {
                break;
            }
        }
        let escaped: Vec<Key> = res.table_of.iter().filter(|((f, pos), _)| res.escapes[*f].contains(pos)).map(|(_, t)| *t).collect();
        res.tainted.extend(escaped);
        // an alias that names no table (reassigned, cyclic) hands its source's table out
        let lost: Vec<Key> = res
            .locals
            .iter()
            .filter_map(|(&(f, pos), l)| match l.init {
                Init::Alias { pos: source } if !res.table_of.contains_key(&(f, pos)) => res.table_of.get(&(f, source)).copied(),
                Init::Member { ref path } if !res.table_of.contains_key(&(f, pos)) => res.walk(f, path),
                Init::Field { ref module, ref key } if !res.table_of.contains_key(&(f, pos)) => res.module_table(module).and_then(|t| res.subtable(t, key)),
                _ => None,
            })
            .collect();
        res.tainted.extend(lost);
        // what the fields of the tables hold
        let mut held: Vec<(Option<Key>, Key)> = Vec::new();
        let mut leaked: Vec<Key> = Vec::new();
        for (f, (_, m)) in res.files.iter().enumerate() {
            for (target, local) in &m.stored {
                let Some(&t) = res.table_of.get(&(f, *local)) else { continue };
                let holder = LPath { base: target.base.clone(), keys: target.keys[..target.keys.len().saturating_sub(1)].to_vec() };
                held.push((res.walk(f, &holder), t));
            }
            leaked.extend(m.leaks.iter().filter_map(|p| res.walk(f, p)));
            leaked.extend(m.leaked_modules.iter().filter_map(|(module, key)| res.subtable(res.module_table(module)?, key)));
        }
        for (f, (_, m)) in res.files.iter().enumerate() {
            let read: Vec<Key> = m.dynamic_reads.iter().filter_map(|p| res.walk(f, p)).collect();
            leaked.extend(held.iter().filter(|(h, _)| h.is_some_and(|h| read.contains(&h))).map(|(_, t)| *t));
        }
        leaked.extend(held.iter().filter(|(h, _)| h.is_none()).map(|(_, t)| *t));
        res.tainted.extend(leaked);
        loop {
            let more: Vec<Key> = held.iter().filter(|(h, t)| h.is_some_and(|h| res.tainted.contains(&h)) && !res.tainted.contains(t)).map(|(_, t)| *t).collect();
            if more.is_empty() {
                break;
            }
            res.tainted.extend(more);
        }
        res.read_objects();
        res
    }

    /// the fields the objects of the classes get, and the objects whose class changes.
    fn read_objects(&mut self) {
        let mut fields: Vec<(String, Key)> = Vec::new();
        let mut loose = HashSet::new();
        let (mut remade, mut unstable) = (HashSet::new(), HashSet::new());
        for (f, (_, m)) in self.files.iter().enumerate() {
            let given: HashMap<usize, Vec<Option<Key>>> = m.objects.iter().fold(HashMap::new(), |mut all, (o, t)| {
                all.entry(*o).or_default().push(t.and_then(|t| self.class((f, t))));
                all
            });
            for (object, classes) in &given {
                let Some(l) = self.locals.get(&(f, *object)) else { continue };
                match &l.init {
                    // `local o = {}; setmetatable(o, T)` makes the object
                    Init::Table | Init::None => {}
                    Init::Receiver { path } => {
                        let own = match path.base {
                            Base::Local(t) if path.keys.is_empty() => self.table_of.get(&(f, t)).copied(),
                            _ => None,
                        };
                        unstable.extend(own.filter(|own| classes.iter().any(|c| *c != Some(*own))));
                    }
                    // `local o = x or {}; setmetatable(o, T)` makes the object too; `local o = B.new(); setmetatable(o, D)` changes it
                    _ if self.instance((f, *object), 0).is_some_and(|(t, _)| classes.iter().any(|c| *c != Some(t))) => {
                        remade.insert(self.origin((f, *object)));
                    }
                    _ => {}
                }
            }
            for w in m.writes.iter().filter(|w| !w.dynamic) {
                let Some(LPath { base, keys }) = &w.target else { continue };
                let [key] = &keys[..] else { continue };
                let Base::Local(pos) = base else { continue };
                if let Some(classes) = given.get(pos) {
                    fields.extend(classes.iter().flatten().map(|c| (key.clone(), *c)));
                }
                if self.table_of.contains_key(&(f, *pos)) {
                    continue;
                }
                match self.instance((f, *pos), 0) {
                    Some((t, _)) => fields.push((key.clone(), t)),
                    None if w.function => {
                        loose.insert(key.clone());
                    }
                    None => {}
                }
            }
            fields.extend(m.object_fields.iter().filter_map(|(t, key)| Some((key.clone(), self.class((f, *t))?))));
        }
        for (key, t) in fields {
            self.object_fields.entry(key).or_default().insert(t);
        }
        (self.loose, self.remade, self.unstable) = (loose, remade, unstable);
    }

    /// The first local that holds the value of a local.
    fn origin(&self, (f, pos): Key) -> Key {
        let mut at = pos;
        for _ in 0..8 {
            match self.locals.get(&(f, at)).map(|l| &l.init) {
                Some(Init::Alias { pos }) => at = *pos,
                _ => break,
            }
        }
        (f, at)
    }

    /// Whether one of the class tables is the other or a parent of it.
    fn related(&self, a: Key, b: Key) -> bool {
        let above = |mut at: Key, wanted: Key| {
            let mut seen = HashSet::new();
            while at != wanted {
                match self.parent(at).filter(|_| seen.insert(at)) {
                    Some(up) => at = up,
                    None => return false,
                }
            }
            true
        };
        above(a, b) || above(b, a)
    }

    /// The functions and values written to the fields of every table.
    fn read_writes(&mut self) {
        self.defs.clear();
        for f in 0..self.files.len() {
            for w in self.files[f].1.writes.clone() {
                let Some(target) = &w.target else { continue };
                if w.dynamic {
                    if let Some(t) = self.walk(f, target) {
                        self.tainted.insert(t);
                    }
                    continue;
                }
                let Some((key, holder)) = target.keys.split_last() else { continue };
                if let Some(t) = self.walk(f, &LPath { base: target.base.clone(), keys: holder.to_vec() }) {
                    self.defs.entry((t, key.clone())).or_default().push((f, w.clone()));
                }
            }
        }
    }

    /// the locals that name a table stored in a field (`local N = M.N`); whether any is new.
    fn name_members(&mut self) -> bool {
        let found: Vec<(Key, Key)> = self.locals.iter()
            .filter(|(k, _)| !self.table_of.contains_key(k) && !self.is_reassigned(k.0, k.1))
            .filter_map(|(k, l)| match &l.init {
                Init::Member { path } => self.walk(k.0, path).map(|t| (*k, t)),
                Init::Field { module, key } => self.subtable(self.module_table(module)?, key).map(|t| (*k, t)),
                Init::Alias { pos } => self.table_of.get(&(k.0, *pos)).map(|t| (*k, *t)),
                _ => None,
            })
            .collect();
        let any = !found.is_empty();
        self.table_of.extend(found);
        any
    }

    /// The table a module returns.
    fn module_table(&self, module: &str) -> Option<Key> {
        let mf = self.module_file(module)?;
        self.table_of.get(&(mf, self.files[mf].1.returns?)).copied()
    }

    /// The table a path names: a local, then the tables stored in its fields.
    fn walk(&self, f: usize, path: &LPath) -> Option<Key> {
        let Base::Local(pos) = path.base else { return None };
        path.keys.iter().try_fold(*self.table_of.get(&(f, pos))?, |t, key| self.subtable(t, key))
    }

    /// The local whose value is the only one written to a field.
    fn stored(&self, t: Key, key: &str) -> Option<Key> {
        let [(wf, w)] = self.defs.get(&(t, key.to_owned())).map(Vec::as_slice)? else { return None };
        self.files[*wf].1.stored.iter().find(|(p, _)| w.target.as_ref() == Some(p)).map(|(_, l)| (*wf, *l))
    }

    fn subtable(&self, t: Key, key: &str) -> Option<Key> {
        self.table_of.get(&self.stored(t, key)?).copied()
    }

    fn module_file(&self, name: &str) -> Option<usize> {
        let rel = name.replace('.', "/");
        // when every file stands in one directory, the root of the repository is above it
        let mut root = self.root.as_str();
        loop {
            let cands: Vec<usize> = [format!("{root}{rel}.lua"), format!("{root}{rel}/init.lua")].iter().filter_map(|c| self.index.get(c).copied()).collect();
            match cands[..] {
                [one] => return Some(one),
                [] => {}
                _ => return None,
            }
            root = &root[..root.trim_end_matches('/').rfind('/')? + 1];
        }
    }

    fn is_reassigned(&self, f: usize, pos: usize) -> bool {
        self.reassigned[f].get(&pos).is_some_and(|n| *n > 0)
    }

    /// Table identity of a local: (file, pos) of the `{}` local it names.
    fn table(&self, key: Key, seen: &mut HashSet<Key>) -> Option<Key> {
        let (f, pos) = key;
        let l = self.locals.get(&key)?;
        if self.is_reassigned(f, pos) {
            return None;
        }
        match &l.init {
            Init::Table => Some(key),
            Init::Require { module } => {
                let mf = self.module_file(module)?;
                let ret = self.files[mf].1.returns?;
                if !seen.insert((mf, ret)) {
                    return None;
                }
                let t = self.table((mf, ret), seen)?;
                (t == (mf, ret)).then_some(t)
            }
            // the table its source names (a cycle or a reassigned source names none)
            Init::Alias { pos: source } => {
                if !seen.insert((f, *source)) {
                    return None;
                }
                self.table((f, *source), seen)
            }
            _ => None,
        }
    }

    /// the class a parent expression names: a class local of the same file, or the
    /// class local a repository module returns (`local B = require("m")`); globals and fields are not provable.
    pub(crate) fn parent_class(&self, f: usize, base: &LPath) -> Option<(usize, usize)> {
        let Base::Local(pos) = base.base else { return None };
        if !base.keys.is_empty() || self.is_reassigned(f, pos) {
            return None;
        }
        let class_at = |file: usize, pos: usize| -> Option<(usize, usize)> {
            let found: Vec<usize> = self.files[file].1.classes.iter().enumerate().filter(|(_, c)| c.pos == Some(pos)).map(|(i, _)| i).collect();
            match found.as_slice() {
                [i] => Some((file, *i)),
                _ => None,
            }
        };
        if let Some(found) = class_at(f, pos) {
            return Some(found);
        }
        match &self.locals.get(&(f, pos))?.init {
            Init::Require { module } => {
                let mf = self.module_file(module)?;
                let ret = self.files[mf].1.returns?;
                if self.is_reassigned(mf, ret) {
                    return None;
                }
                class_at(mf, ret)
            }
            _ => None,
        }
    }

    pub(crate) fn files(&self) -> &[(String, Model)] {
        &self.files
    }

    pub(crate) fn file_index(&self, path: &str) -> Option<usize> {
        self.index.get(path).copied()
    }

    pub(crate) fn path(&self, f: usize) -> &str {
        &self.files[f].0
    }

    pub(crate) fn resolve(&self, f: usize, c: &Call) -> Res {
        // `require("m").f(…)`: the field of the table the module returns
        if let Some(module) = &c.module {
            let Some(mf) = self.module_file(module) else { return Res::Unresolved("external_module") };
            let Some(ret) = self.files[mf].1.returns else { return Res::Unresolved("not_table") };
            let Some(&t) = self.table_of.get(&(mf, ret)) else { return Res::Unresolved("not_table") };
            return self.table_field(t, c.method.as_deref().unwrap_or(""));
        }
        if c.kind == "invoke" {
            let key = c.method.as_deref().unwrap_or("");
            if let Some((path, then)) = &c.of {
                return self.result(f, path, then).map_or(Res::Unresolved("receiver_type"), |t| self.on_object(t, key));
            }
            let Some(path) = &c.receiver else { return Res::Unresolved("receiver_type") };
            if !path.keys.is_empty() {
                return self.walk(f, path).map_or(Res::Unresolved("nested_field"), |t| self.inherited(t, key));
            }
            return self.member(f, path, c.method.as_deref().unwrap_or(""));
        }
        let Some(path) = &c.callee else { return Res::Unresolved("receiver_type") };
        let base = match path.base {
            Base::Global(_) => return Res::Unresolved("global"),
            Base::Local(p) => p,
        };
        if path.keys.is_empty() {
            let Some(l) = self.locals.get(&(f, base)) else { return Res::Unresolved("local_value") };
            return match &l.init {
                Init::Function { span } if !self.is_reassigned(f, base) => Res::Edge((f, span.0), "lua_local_v1"),
                // `local run = M.run`, `local run = require("m").run`
                Init::Member { path } if !self.is_reassigned(f, base) => {
                    let Some((key, holder)) = path.keys.split_last() else { return Res::Unresolved("local_value") };
                    self.walk(f, &LPath { base: path.base.clone(), keys: holder.to_vec() }).map_or(Res::Unresolved("local_value"), |t| self.inherited(t, key))
                }
                Init::Field { module, key } if !self.is_reassigned(f, base) => self.module_table(module).map_or(Res::Unresolved("local_value"), |t| self.inherited(t, key)),
                _ => Res::Unresolved("local_value"),
            };
        }
        if let [holder @ .., key] = &path.keys[..] {
            if !holder.is_empty() {
                return self.walk(f, &LPath { base: path.base.clone(), keys: holder.to_vec() }).map_or(Res::Unresolved("nested_field"), |t| self.inherited(t, key));
            }
        }
        self.member(f, path, &path.keys[0])
    }

    /// a field of the table a local names, else a method of the class of the object it holds.
    fn member(&self, f: usize, path: &LPath, key: &str) -> Res {
        let direct = self.field(f, path, key);
        let Base::Local(pos) = path.base else { return direct };
        match direct {
            Res::Unresolved("unknown_field") => match self.table_of.get(&(f, pos)) {
                Some(&t) => self.inherited(t, key),
                None => direct,
            },
            Res::Unresolved("not_table") => match self.instance((f, pos), 0) {
                Some(object) => self.on_object(object, key),
                None => direct,
            },
            _ => direct,
        }
    }

    /// A method of an object of the class table T; `own`: a `self`, which may be an object of a class of the repository
    /// below T.
    fn on_object(&self, (t, own): (Key, bool), key: &str) -> Res {
        if own && self.redefined(t, key) {
            return Res::Unresolved("overridable");
        }
        let hidden = self.object_fields.get(key).is_some_and(|classes| classes.iter().any(|c| self.related(*c, t)));
        if hidden || self.loose.contains(key) || self.unstable.iter().any(|c| self.related(*c, t)) {
            return Res::Unresolved("object_field");
        }
        match self.inherited(t, key) {
            Res::Edge(target, _) => Res::Edge(target, "lua_instance_v1"),
            open => open,
        }
    }

    /// the class table of the object `M.new():a():b()` gives.
    fn result(&self, f: usize, path: &LPath, then: &[String]) -> Option<(Key, bool)> {
        let (key, holder) = path.keys.split_last()?;
        let made = |found: Res, current: Option<(Key, bool)>| -> Option<(Key, bool)> {
            let Res::Edge((wf, start), _) = found else { return None };
            let m = &self.files[wf].1;
            match m.factories.iter().find(|(s, _)| *s == start) {
                Some((_, metatable)) => self.class((wf, *metatable)).map(|t| (t, false)),
                None => current.filter(|_| m.fluent.contains(&start)),
            }
        };
        let holder = LPath { base: path.base.clone(), keys: holder.to_vec() };
        let first = match self.walk(f, &holder) {
            Some(t) => made(self.inherited(t, key), None),
            None => {
                let Base::Local(pos) = holder.base else { return None };
                let object = self.instance((f, pos), 1).filter(|_| holder.keys.is_empty())?;
                made(self.on_object(object, key), Some(object))
            }
        };
        then.iter().try_fold(first?, |object, method| made(self.on_object(object, method), Some(object)))
    }

    /// The field on the table, else on the parents its literal metatables name (`{__index = B}`).
    fn inherited(&self, t: Key, key: &str) -> Res {
        let mut seen = HashSet::new();
        let mut current = t;
        loop {
            match self.table_field(current, key) {
                Res::Unresolved("unknown_field") => {}
                found => return found,
            }
            if !seen.insert(current) {
                return Res::Unresolved("unknown_field");
            }
            match self.parent(current) {
                Some(p) => current = p,
                None => return Res::Unresolved("unknown_field"),
            }
        }
    }

    fn parent(&self, t: Key) -> Option<Key> {
        let class = self.files[t.0].1.classes.iter().find(|c| c.pos == Some(t.1) && c.kind == "setmetatable")?;
        let base = class.base.as_ref().filter(|b| b.keys.is_empty())?;
        let Base::Local(pos) = base.base else { return None };
        self.table_of.get(&(t.0, pos)).copied()
    }

    fn redefined(&self, t: Key, key: &str) -> bool {
        self.files.iter().enumerate().flat_map(|(f, (_, m))| m.classes.iter().filter_map(move |c| c.pos.map(|p| (f, p)))).any(|c| {
            let mut seen = HashSet::new();
            let mut up = self.parent(c);
            while let Some(p) = up.filter(|p| seen.insert(*p)) {
                if p == t {
                    return self.defs.contains_key(&(c, key.to_owned()));
                }
                up = self.parent(p);
            }
            false
        })
    }

    /// The class table of the object a local holds, and whether it is the receiver of a method.
    fn instance(&self, key: Key, depth: usize) -> Option<(Key, bool)> {
        let (f, pos) = key;
        if depth > 8 || self.is_reassigned(f, pos) || self.remade.contains(&self.origin(key)) {
            return None;
        }
        match &self.locals.get(&key)?.init {
            Init::Instance { pos: t } => self.class((f, *t)).map(|t| (t, false)),
            Init::Receiver { path } => match path.base {
                Base::Local(t) if path.keys.is_empty() => self.table_of.get(&(f, t)).map(|t| (*t, true)),
                _ => None,
            },
            // (a value that names itself has no first object)
            Init::Result { path, .. } if path.base == Base::Local(pos) => None,
            Init::Result { path, then } => self.result(f, path, then),
            Init::Alias { pos: source } => self.instance((f, *source), depth + 1),
            _ => None,
        }
    }

    /// The table a metatable names, when its objects read their methods from it (`T.__index = T`).
    fn class(&self, metatable: Key) -> Option<Key> {
        let (f, pos) = metatable;
        let table = |key: Key| match self.locals.get(&key).map(|l| &l.init) {
            Some(Init::Receiver { path }) if path.keys.is_empty() => match path.base {
                Base::Local(t) => self.table_of.get(&(key.0, t)).copied(),
                Base::Global(_) => None,
            },
            _ => self.table_of.get(&key).copied(),
        };
        let t = table((f, pos))?;
        self.files.get(t.0)?.1.self_index.iter().any(|p| table((t.0, *p)) == Some(t)).then_some(t)
    }

    fn field(&self, f: usize, path: &LPath, key: &str) -> Res {
        let base = match path.base {
            Base::Global(_) => return Res::Unresolved("global"),
            Base::Local(p) => p,
        };
        let Some(&t) = self.table_of.get(&(f, base)) else { return Res::Unresolved("not_table") };
        self.table_field(t, key)
    }

    fn table_field(&self, t: Key, key: &str) -> Res {
        if self.tainted.contains(&t) {
            return Res::Unresolved("escaped");
        }
        let ds = self.defs.get(&(t, key.to_string())).map(Vec::as_slice).unwrap_or(&[]);
        match ds {
            [] => Res::Unresolved("unknown_field"),
            [(wf, w)] if w.function => match w.r#fn {
                Some(start) => Res::Edge((*wf, start), "lua_field_v1"),
                None => Res::Unresolved("unknown_field"),
            },
            // `M.run = run` with a local function
            [_] => match self.stored(t, key).filter(|(f, l)| !self.is_reassigned(*f, *l)) {
                Some((f, l)) => match self.locals.get(&(f, l)).map(|l| &l.init) {
                    Some(Init::Function { span }) => Res::Edge((f, span.0), "lua_field_v1"),
                    _ => Res::Unresolved("unknown_field"),
                },
                None => Res::Unresolved("unknown_field"),
            },
            _ => Res::Unresolved("reassigned"),
        }
    }
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let mut files = Vec::new();
    let mut all_paths = Vec::new();
    let mut fn_nodes: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut callers = Vec::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if node.node_type == NodeType::CodeFile {
            if let Some(path) = p.get_string("path") {
                all_paths.push(path.to_string());
            }
        }
        if p.get_string("language") != Some("lua") {
            continue;
        }
        let Some(path) = p.get_string("path") else { continue };
        if node.node_type == NodeType::CodeFile {
            if let Some(model) = p.get_string("lua_model").and_then(|m| serde_json::from_str::<Model>(m).ok()) {
                files.push((path.to_string(), model));
            }
        }
        if let Some(i) = p.get_int("lua_function") {
            fn_nodes.insert((path.to_string(), i as usize), id);
        }
        if p.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if files.is_empty() {
        return;
    }
    // function start -> node, per file
    let starts: HashMap<(String, usize), usize> = files
        .iter()
        .flat_map(|(path, m)| m.functions.iter().enumerate().map(move |(i, f)| ((path.clone(), f.span.0), i)))
        .collect();
    let resolver = Resolver::new(files, &all_paths);
    // `Extends` from a class table to its parent class of the repository
    let mut class_nodes: HashMap<(String, usize), NodeId> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        if node.node_type == NodeType::Class && node.properties.get_string("language") == Some("lua") {
            if let (Some(path), Some(i)) = (node.properties.get_string("path"), node.properties.get_int("lua_class_index")) {
                class_nodes.insert((path.to_owned(), i as usize), id);
            }
        }
    }
    let mut extends = Vec::new();
    for (f, (path, model)) in resolver.files().iter().enumerate() {
        for (i, class) in model.classes.iter().enumerate() {
            let Some(base) = &class.base else { continue };
            let Some((tf, ti)) = resolver.parent_class(f, base) else { continue };
            let from = class_nodes.get(&(path.clone(), i));
            let to = class_nodes.get(&(resolver.path(tf).to_owned(), ti));
            if let (Some(&from), Some(&to)) = (from, to) {
                if from != to {
                    extends.push((from, to));
                }
            }
        }
    }
    for (from, to) in extends {
        let exists = graph.get_edges_between(from, to).unwrap_or_default().iter().any(|e| graph.get_edge(*e).is_ok_and(|e| e.edge_type == EdgeType::Extends));
        if !exists {
            let _ = graph.add_edge(from, to, EdgeType::Extends, PropertyMap::new().with("resolver", "lua_class_v1").with("resolved_by", "lua_class"));
        }
    }
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let Some(path) = node.properties.get_string("path").map(str::to_owned) else { continue };
        let f = resolver.file_index(&path);
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("lua_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let (Some(f), Ok(call)) = (f, serde_json::from_value::<Call>(site["lua_call"].clone())) else {
                site["reason"] = "invalid".into();
                remaining.push(site);
                continue;
            };
            match resolver.resolve(f, &call) {
                Res::Unresolved(reason) => {
                    site["reason"] = reason.into();
                    remaining.push(site);
                }
                Res::Edge((tf, start), resolver_name) => {
                    let tpath = resolver.path(tf).to_string();
                    let target = starts.get(&(tpath.clone(), start)).and_then(|i| fn_nodes.get(&(tpath, *i)));
                    let Some(&target) = target else {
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
                        .with("call_site_kind", call.kind.clone())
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
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! names — scopes, the assignments that reach a use, imports and exports.
use super::eval::*;
use super::flow::Reach;
use super::ir::*;
use super::library::{library_star, refused_star};
use codegraph::NodeType;
use codegraph_typescript::ModuleUse;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Found {
    File(Rc<str>),
    /// No file of the repository.
    Outside,
    /// Several files, or a specifier that is not read.
    Unclear,
}

/// What `from m import *` gives a name.
enum Brought {
    Value(V, bool),
    /// The module certainly has no such name.
    Nothing,
    /// The module brings the name, and what it is is not proved.
    Shown,
    /// A module that is not read: outside the repository, or with an `__all__` that is computed.
    Unread,
}

pub(super) fn is_script(path: &str) -> bool {
    matches!(path.rsplit('.').next(), Some("py" | "pyi" | "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs"))
}

fn normalize(path: PathBuf) -> String {
    let mut out = PathBuf::new();
    for c in path.components() {
        if c == Component::ParentDir {
            out.pop();
        } else if c != Component::CurDir {
            out.push(c);
        }
    }
    out.to_string_lossy().into_owned()
}

impl Scripts<'_> {
    /// Python files by the last segment of their module name.
    fn python_files(&self) -> &HashMap<String, Vec<String>> {
        self.python.get_or_init(|| {
            let mut all: HashMap<String, Vec<String>> = HashMap::new();
            for (_, n) in self.graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::CodeFile) {
                let Some(path) = n.properties.get_string("path").filter(|p| p.ends_with(".py")) else { continue };
                let stem = path.trim_end_matches(".py");
                let name = stem.strip_suffix("/__init__").unwrap_or(stem).rsplit('/').next().unwrap_or("");
                all.entry(name.to_owned()).or_default().push(path.to_owned());
            }
            all
        })
    }

    /// The directory all the Python files are in.
    fn python_root(&self) -> PathBuf {
        let mut all = self.python_files().values().flatten().filter_map(|p| Path::new(p).parent());
        let first = all.next().map(Path::to_path_buf).unwrap_or_default();
        all.fold(first, |root, dir| root.components().zip(dir.components()).take_while(|(a, b)| a == b).map(|(a, _)| a.as_os_str()).collect())
    }

    fn python_file(&self, path: &str) -> bool {
        let stem = path.trim_end_matches(".py");
        let name = stem.strip_suffix("/__init__").unwrap_or(stem).rsplit('/').next().unwrap_or("");
        self.python_files().get(name).is_some_and(|l| l.iter().any(|p| p == path))
    }

    /// The file of a Python module name read in `from` (as `codegraph_python::correctness` resolves it).
    pub(super) fn python_module(&self, from: &str, module: &str) -> Found {
        let key = (from.to_owned(), module.to_owned());
        if let Some(f) = self.found_modules.borrow().get(&key) {
            return f.clone();
        }
        let dots = module.chars().take_while(|c| *c == '.').count();
        let suffix = module[dots..].replace('.', "/");
        let mut found: Vec<String> = Vec::new();
        if dots > 0 {
            let mut base = Path::new(from).parent().map(Path::to_path_buf).unwrap_or_default();
            for _ in 1..dots {
                base.pop();
            }
            let candidates = if suffix.is_empty() { vec![base.join("__init__.py")] } else { vec![base.join(format!("{suffix}.py")), base.join(&suffix).join("__init__.py")] };
            found.extend(candidates.into_iter().map(normalize).filter(|p| self.python_file(p)));
        } else {
            for p in self.python_files().get(suffix.rsplit('/').next().unwrap_or("")).into_iter().flatten() {
                let root = [format!("/{suffix}.py"), format!("/{suffix}/__init__.py")].iter().find_map(|t| p.strip_suffix(t.as_str()).map(str::to_owned));
                // inside a package the module's name starts with the package's
                if root.is_some_and(|r| !self.python_file(&format!("{r}/__init__.py"))) {
                    found.push(p.clone());
                }
            }
            // the only file of that name, where the import can find it
            if let [file] = &found[..] {
                let top = suffix.split('/').next().unwrap_or("");
                let root = [format!("/{suffix}.py"), format!("/{suffix}/__init__.py")].iter().find_map(|t| file.strip_suffix(t.as_str()).map(str::to_owned)).unwrap_or_default();
                if !codegraph_python::module_path::visible(from, &root, top, &|p| self.python_file(p)) {
                    found.clear();
                }
            }
        }
        // a checkout in a directory named as the package: a module is not looked for above the repository
        if found.len() > 1 {
            let root = self.python_root();
            let below: Vec<String> = found.iter().filter(|p| [format!("/{suffix}.py"), format!("/{suffix}/__init__.py")].iter().find_map(|t| p.strip_suffix(t.as_str())).is_some_and(|r| Path::new(r).starts_with(&root))).cloned().collect();
            if below.len() == 1 {
                found = below;
            }
        }
        let out = match &found[..] {
            [one] => Found::File(one.as_str().into()),
            [] => Found::Outside,
            _ => Found::Unclear,
        };
        self.found_modules.borrow_mut().insert(key, out.clone());
        out
    }

    fn module_index(&self) -> &codegraph_typescript::ModuleBindingIndex {
        self.modules.get_or_init(|| codegraph_typescript::ModuleBindingIndex::new(self.graph))
    }

    pub(super) fn script_module(&self, from: &str, module: &str, want: Want) -> Found {
        self.module_used(from, module, if want == Want::Type { ModuleUse::Type } else { ModuleUse::Import })
    }

    fn module_used(&self, from: &str, module: &str, usage: ModuleUse) -> Found {
        let key = (format!("{from}\n{usage:?}"), module.to_owned());
        if let Some(f) = self.found_modules.borrow().get(&key) {
            return f.clone();
        }
        let out = match self.module_index().file_of(from, module, usage) {
            Some(file) => Found::File(file.as_str().into()),
            None if self.module_index().is_outside(from, module) => Found::Outside,
            None => Found::Unclear,
        };
        self.found_modules.borrow_mut().insert(key, out.clone());
        out
    }

    /// `require('m')`, `import('m')`, `import * as x from 'm'`
    pub(super) fn module_value(&self, u: &Rc<Unit>, module: &str, usage: ModuleUse) -> V {
        match self.module_used(&u.path, module, usage) {
            Found::File(file) => {
                let Some(target) = self.unit(&file) else { return V::Unknown };
                if target.opaque_exports {
                    return V::Blocked;
                }
                // `module.exports = f; module.exports.a = g`: the members are looked up first
                if let Some(whole) = target.whole_export.filter(|_| target.exports.is_empty()) {
                    return self.whole(&target, whole);
                }
                V::Module(Some(file), module.into())
            }
            Found::Outside => V::Foreign,
            Found::Unclear => V::Unknown,
        }
    }

    /// The value of `module.exports = …`: a function written there is defined by it.
    pub(super) fn whole(&self, u: &Rc<Unit>, e: ExprId) -> V {
        match self.ex(u, e, &None) {
            V::Func(f) if {
                let mut at = e;
                while let E::Same(inner) = u.expr(at).kind {
                    at = inner;
                }
                matches!(u.expr(at).kind, E::Func(_))
            } => V::Func(FuncRef { direct: true, ..f }),
            v => v,
        }
    }

    /// What `name` of a module is, and whether it stands for an instance type already (a type alias).
    pub(super) fn exported(&self, file: &str, name: &str, want: Want) -> (V, bool) {
        // modules may import a name from each other
        self.within_bounds(|| self.exported_from(file, name, want, 0))
    }

    fn exported_from(&self, file: &str, name: &str, want: Want, depth: usize) -> (V, bool) {
        let Some(u) = self.unit(file) else { return (V::Unknown, false) };
        if depth > 16 {
            return (V::Unknown, false);
        }
        if u.lang == Lang::Python {
            if u.scopes[0].binds.contains_key(name) {
                return self.name(&u, 0, name, None, want, &None);
            }
            // a submodule, once something imports it
            let dir = if file.ends_with("/__init__.py") { Path::new(file).parent() } else { None };
            if let Some(dir) = dir {
                let candidates = [dir.join(format!("{name}.py")), dir.join(name).join("__init__.py")];
                let here: Vec<String> = candidates.iter().map(|p| p.to_string_lossy().into_owned()).filter(|p| self.python_file(p)).collect();
                if let [one] = &here[..] {
                    return (V::Module(Some(one.as_str().into()), "".into()), false);
                }
            }
            return if u.stars.is_empty() { (V::Blocked, false) } else { self.starred(&u, name, want) };
        }
        if u.opaque_exports {
            return (V::Blocked, false);
        }
        let mut found: Vec<(V, bool)> = Vec::new();
        for e in u.exports.get(name).into_iter().flatten() {
            found.push(match e {
                Export::Local(local) => self.name(&u, 0, local, None, want, &None),
                Export::Value(e) => match self.ex(&u, *e, &None) {
                    // `exports.f = function …` defines the export
                    V::Func(f) => (V::Func(FuncRef { direct: true, ..f }), false),
                    v => (v, false),
                },
                Export::From(module, local) => match self.script_module(file, module, want) {
                    Found::File(target) => self.exported_from(&target, local, want, depth + 1),
                    Found::Outside => (V::Foreign, false),
                    Found::Unclear => self.imported(&u, module, Some(local), want),
                },
                Export::Module(module) => (self.module_value(&u, module, ModuleUse::Import), false),
            });
        }
        if found.is_empty() {
            if let Some(whole) = u.whole_export {
                let v = self.whole(&u, whole);
                return if name == "default" { (v, false) } else { (self.attr(&v, name), false) };
            }
            if name == "default" {
                // the default of a CommonJS file is its `module.exports`
                return if u.exports.is_empty() { (V::Unknown, false) } else { (V::Module(Some(file.into()), "".into()), false) };
            }
            for module in &u.export_stars {
                match self.script_module(file, module, want) {
                    Found::File(target) => {
                        let v = self.exported_from(&target, name, want, depth + 1);
                        if !matches!(v.0, V::Blocked) {
                            found.push(v);
                        }
                    }
                    Found::Unclear => found.push(self.imported(&u, module, Some(name), want)),
                    // the name may come from there
                    Found::Outside => found.push((V::Unknown, false)),
                }
            }
        }
        let alias = found.iter().any(|f| f.1);
        if found.len() == 1 {
            return found.pop().unwrap();
        }
        (join(found.into_iter().map(|f| f.0).collect()), alias)
    }

    /// A name only `from m import *` can bring: the one module that provides it.
    fn starred(&self, u: &Rc<Unit>, name: &str, want: Want) -> (V, bool) {
        if name.starts_with('_') {
            return (V::Blocked, false);
        }
        let mut found = Vec::new();
        let mut unread = false;
        for star in &u.stars {
            match self.brought(u, star, name, want) {
                Brought::Shown => return (V::Blocked, false),
                Brought::Value(v, alias) => found.push((v, alias)),
                Brought::Unread => unread = true,
                Brought::Nothing => {}
            }
        }
        match found.len() {
            // a module that is not read may bring the name
            _ if unread && refused_star(name) => (V::Blocked, false),
            0 if unread => (V::Unknown, false),
            0 => (V::Ext(format!("builtins.{name}").into()), false),
            1 => found.pop().unwrap(),
            _ => (V::Blocked, false),
        }
    }

    /// What `from m import *` gives a name.
    fn brought(&self, u: &Rc<Unit>, star: &StarImport, name: &str, want: Want) -> Brought {
        // `*` leaves out the names that start with `_`, unless an `__all__` lists them
        let Found::File(file) = self.python_module(&u.path, &star.module) else {
            return match library_star(&star.module, name) {
                _ if name.starts_with('_') => Brought::Nothing,
                Some(true) => Brought::Value(V::Ext(format!("{}.{name}", star.module).into()), false),
                Some(false) => Brought::Nothing,
                None => Brought::Unread,
            };
        };
        let Some(target) = self.unit(&file) else { return Brought::Unread };
        if target.scopes[0].binds.contains_key("__all__") {
            // a literal `__all__` tells the names, `_` ones too; a computed one may leave a name out
            return match &target.all_names {
                Some(all) if !all.iter().any(|n| n == name) => Brought::Nothing,
                Some(_) if target.scopes[0].binds.contains_key(name) => {
                    let (v, alias) = self.within_bounds(|| self.name(&target, 0, name, None, want, &None));
                    Brought::Value(v, alias)
                }
                None if !target.scopes[0].binds.contains_key(name) => Brought::Unread,
                _ => Brought::Shown,
            };
        }
        if name.starts_with('_') {
            return Brought::Nothing;
        }
        if target.scopes[0].binds.contains_key(name) {
            // modules may bring each other's names
            let (v, alias) = self.within_bounds(|| self.name(&target, 0, name, None, want, &None));
            return Brought::Value(v, alias);
        }
        // the module may get the name from another star import
        let mut out = Brought::Shown;
        self.within_bounds(|| {
            out = Brought::Nothing;
            for s in &target.stars {
                match self.brought(&target, s, name, want) {
                    Brought::Nothing => {}
                    Brought::Unread => out = Brought::Unread,
                    _ => {
                        out = Brought::Shown;
                        break;
                    }
                }
            }
            (V::Null, false)
        });
        if self.exhausted() { Brought::Shown } else { out }
    }

    pub(super) fn space_member(&self, u: &Rc<Unit>, scope: ScopeId, name: &str, want: Want) -> (V, bool) {
        if u.scopes[scope as usize].binds.contains_key(name) { self.name(u, scope, name, None, want, &None) } else { (V::Blocked, false) }
    }

    /// The bindings that count for a use: TypeScript keeps types and values apart.
    fn binds<'u>(&self, u: &'u Unit, scope: ScopeId, name: &str, want: Want) -> Option<Vec<&'u Bind>> {
        let all = u.scopes[scope as usize].binds.get(name)?;
        if u.lang == Lang::Python {
            return Some(all.iter().collect());
        }
        let kept: Vec<&Bind> = all.iter().filter(|b| match (&b.kind, want) {
            (B::TypeParam(..), Want::Value) => false,
            (B::Alias { ty, .. }, Want::Value) => matches!(u.types[*ty as usize], T::Prim),
            (B::Class(c), Want::Value) => !u.class(*c).interface,
            (B::Class(_) | B::Alias { .. } | B::TypeParam(..) | B::Import { .. } | B::Namespace(_) | B::Same(_), Want::Type) => true,
            // `const { Node } = require('./m')`, a JavaScript class value
            (B::Value { path, value: Some(v), .. }, Want::Type) => !path.is_empty() || matches!(u.expr(*v).kind, E::Module(_) | E::Class(_) | E::Attr(..) | E::Func(_)),
            (B::Func(f), Want::Type) => u.func(*f).builds.is_some(),
            (_, Want::Type) => false,
            _ => true,
        }).collect();
        (!kept.is_empty()).then_some(kept)
    }

    /// The scope a name used in `scope` belongs to.
    pub(super) fn owner_of(&self, u: &Unit, scope: ScopeId, name: &str) -> Option<ScopeId> {
        self.owner_wanted(u, scope, name, Want::Value)
    }

    fn owner_wanted(&self, u: &Unit, scope: ScopeId, name: &str, want: Want) -> Option<ScopeId> {
        let mut at = Some(scope);
        while let Some(s) = at {
            let sc = &u.scopes[s as usize];
            // the names of a Python class are not seen from the functions inside it
            let hidden = u.lang == Lang::Python && s != scope && matches!(sc.kind, ScopeKind::Class(_));
            if hidden && !(want == Want::Type && sc.binds.get(name).is_some_and(|b| b.iter().any(|b| matches!(b.kind, B::TypeParam(..))))) {
                at = sc.parent;
                continue;
            }
            if self.binds(u, s, name, want).is_some() {
                return Some(s);
            }
            if u.lang == Lang::Python && sc.binds.contains_key(&format!("#global:{name}")) {
                return Some(0);
            }
            at = sc.parent;
        }
        None
    }

    /// The binding stands in a loop the use is in too: a later round sees it.
    pub(super) fn loops_back(&self, u: &Unit, b: &Bind, block: BlockId) -> bool {
        self.loops_back_since(u, b, block, 0)
    }

    /// The same for loops that start after `since`: what an earlier one tests is tested again in every round.
    pub(super) fn loops_back_since(&self, u: &Unit, b: &Bind, mut block: BlockId, since: u32) -> bool {
        loop {
            let k = &u.blocks[block as usize];
            if k.kind == BlockKind::Func {
                return false;
            }
            if k.kind == BlockKind::Loop && k.at >= since && u.within(b.block, block) {
                return true;
            }
            match k.parent {
                Some(p) => block = p,
                None => return false,
            }
        }
    }

    /// The bindings that may hold where the name is used. Used from another function: those that
    /// hold where the function is made, and every later one.
    pub(super) fn reaching<'u>(&self, u: &'u Rc<Unit>, all: Vec<&'u Bind>, at: Option<(u32, BlockId)>) -> Reach<'u> {
        let (foreign, own): (Vec<&Bind>, Vec<&Bind>) = all.iter().copied().partition(|b| b.foreign);
        let everything = |none| Reach { binds: all.clone(), none };
        let Some(frame) = own.first().map(|b| u.frame(b.block)) else { return everything(true) };
        if own.iter().any(|b| u.frame(b.block) != frame) {
            return everything(true);
        }
        // the assignment around the use, with none between them nor in a later round of a loop
        let certain = match at {
            Some((pos, block)) if u.frame(block) == frame => own.iter().filter(|b| b.at <= pos).max_by_key(|b| b.at)
                .filter(|d| u.within(block, d.block) && !own.iter().any(|b| !std::ptr::eq(*b, **d) && (b.at == d.at || self.loops_back(u, b, block)))),
            Some(_) if frame != 0 => None,
            _ => own.iter().max_by_key(|b| b.at).filter(|d| d.block == frame && !own.iter().any(|b| !std::ptr::eq(*b, **d) && b.at == d.at)),
        };
        if let Some(one) = certain {
            let mut binds = vec![*one];
            binds.extend(foreign);
            return Reach { binds, none: false };
        }
        let swallows = |items: &[ExprId]| self.swallows(u, items);
        let mut out = match at {
            Some((pos, block)) if u.frame(block) == frame => u.reach(&own, frame, Some((pos, block)), &swallows),
            Some((_, block)) if frame != 0 => {
                let mut made = u.frame(block);
                let (pos, around) = loop {
                    match u.blocks[made as usize].parent {
                        // a declaration may be called before its place
                        _ if u.blocks[made as usize].at == 0 => return everything(true),
                        Some(p) if u.frame(p) == frame => break (u.blocks[made as usize].at, p),
                        Some(p) => made = u.frame(p),
                        None => return everything(true),
                    }
                };
                let mut out = u.reach(&own, frame, Some((pos, around)), &swallows);
                for b in &own {
                    if (b.at > pos || self.loops_back(u, b, around)) && !out.binds.iter().any(|o| std::ptr::eq(*o, *b)) {
                        out.binds.push(b);
                    }
                }
                out
            }
            // the functions of a module run once it is loaded: what is left in the name
            _ => {
                let out = u.reach(&own, frame, None, &swallows);
                if out.binds.is_empty() {
                    return everything(true);
                }
                out
            }
        };
        out.binds.extend(foreign);
        out
    }

    /// One of the objects of a `with` may end an exception raised in its body.
    fn swallows(&self, u: &Rc<Unit>, items: &[ExprId]) -> bool {
        items.iter().any(|item| {
            if let E::Call { callee, .. } = &u.expr(*item).kind {
                if matches!(&u.expr(*callee).kind, E::Name(n) | E::Attr(_, n) if n == "suppress" || n == "raises" || n.starts_with("assertRaises")) {
                    return true;
                }
                if let V::Func(f) = self.ex(u, *callee, &None) {
                    if f.unit.func(f.id).is_context {
                        return f.unit.func(f.id).swallows;
                    }
                }
            }
            let V::Inst(c) = self.ex(u, *item, &None) else { return false };
            self.lineage(&c).iter().find_map(|s| match s {
                Step::Class(k) => ["__exit__", "__aexit__"].iter().find_map(|m| k.class().methods.get(*m)).map(|list| list.iter().any(|f| k.unit.func(*f).swallows)),
                Step::Gap(..) => None,
            }).unwrap_or(false)
        })
    }

    fn always(&self, u: &Unit, b: &Bind) -> bool {
        let mut k = b.block;
        loop {
            match u.blocks[k as usize].kind {
                BlockKind::Cond | BlockKind::Loop => return false,
                BlockKind::Func => return true,
                BlockKind::Plain => {}
            }
            match u.blocks[k as usize].parent {
                Some(p) => k = p,
                None => return true,
            }
        }
    }

    /// The value (or the type) a name has, and whether a type name stands for an instance already.
    pub(super) fn name(&self, u: &Rc<Unit>, scope: ScopeId, name: &str, at: Option<(u32, BlockId)>, want: Want, env: &Env) -> (V, bool) {
        let Some(owner) = self.owner_wanted(u, scope, name, want) else {
            if u.lang == Lang::Python {
                if u.stars.is_empty() {
                    return (V::Ext(format!("builtins.{name}").into()), false);
                }
                return self.starred(u, name, want);
            }
            // the module's own exports
            if u.commonjs && name == "exports" {
                return (V::Module(Some(u.path.as_str().into()), "".into()), false);
            }
            // a global of the platform; a script without imports may use the globals of other scripts
            return (if u.is_module { V::Ext(name.into()) } else { V::Unknown }, false);
        };
        let Some(mut all) = self.binds(u, owner, name, want) else { return (V::Blocked, false) };
        if u.lang == Lang::Python && owner == 0 && all.len() > 1 {
            // `if __name__ == "__main__":` does not run for the files that import the module; there, a module that imports a
            // name from itself gives it its own definition
            let own = |b: &Bind| matches!(&b.kind, B::Import { module, name: Some(n) } if n == name && self.python_module(&u.path, module) == Found::File(u.path.as_str().into()));
            // `try: from _speedups import f`: the compiled twin of a definition of the file
            let twin = |b: &Bind| matches!(&b.kind, B::Import { module, name: Some(_) } if module.rsplit('.').next().is_some_and(|m| m.starts_with('_'))
                && u.blocks[b.block as usize].kind == BlockKind::Cond && !matches!(self.python_module(&u.path, module), Found::File(_)));
            let defined = all.iter().any(|b| matches!(b.kind, B::Func(_) | B::Class(_)));
            let kept: Vec<&Bind> = all.iter().copied().filter(|b| !own(b) && !(defined && twin(b)) && (at.is_some() || !u.in_main(b.block))).collect();
            if !kept.is_empty() {
                all = kept;
            }
        }
        let functions: Vec<FuncId> = all.iter().filter_map(|b| if let B::Func(f) = b.kind { Some(f) } else { None }).collect();
        if functions.len() == all.len() && all.len() > 1 && u.lang == Lang::TypeScript {
            // overload headers and their implementation
            let bodies: Vec<FuncId> = functions.iter().copied().filter(|f| u.func(*f).kind != FuncKind::Signature).collect();
            let headers: Vec<FuncId> = functions.iter().copied().filter(|f| u.func(*f).kind == FuncKind::Signature).collect();
            let [one] = bodies[..] else { return (V::Blocked, false) };
            return (V::Func(FuncRef { unit: u.clone(), id: one, headers: Rc::new(headers), env: None, recv: None, direct: true }), false);
        }
        if let (true, [first, others @ ..]) = (u.lang != Lang::Python && want == Want::Value, &all[..]) {
            if let B::Value { value: Some(e), path, .. } = &first.kind {
                let f = written_function(u, *e).filter(|_| path.is_empty());
                if let Some(f) = f.filter(|f| self.only_assigns_itself(u, owner, name, *f, others)) {
                    return (V::Func(FuncRef { unit: u.clone(), id: f, headers: Rc::new(Vec::new()), env: env.clone(), recv: None, direct: true }), false);
                }
            }
        }
        // a name of an outer scope read from a function body: every assignment may be the current one
        // a TypeScript variable keeps its written type whatever it is given
        if u.lang == Lang::TypeScript {
            if let Some(b) = all.iter().find(|b| matches!(&b.kind, B::Value { ty: Some(_), path, .. } if path.is_empty())) {
                return (self.bound(u, owner, name, b, want, env).0, false);
            }
        }
        // without a written type, that of its initializer
        if let (Lang::TypeScript, [Bind { kind: B::Value { ty: None, value: Some(_), path }, .. }, _, ..]) = (u.lang, &all[..]) {
            if path.is_empty() {
                let v = self.bound(u, owner, name, all[0], want, env).0;
                if want == Want::Value && fixes_type(&v) && !all[1..].iter().any(|b| other_class(&v, &self.bound(u, owner, name, b, want, env).0)) {
                    return (v, false);
                }
            }
        }
        // and so does a parameter written with one class
        if u.lang == Lang::TypeScript && all.len() > 1 {
            if let Some(b) = all.iter().find(|b| matches!(&b.kind, B::Param(f, i, path) if path.is_empty() && u.func(*f).params.get(*i).is_some_and(|p| p.ty.is_some()))) {
                if let (v @ V::Inst(_), _) = self.bound(u, owner, name, b, want, env) {
                    return (v, false);
                }
            }
        }
        // read from another function: a last assignment of `None` is what stays in the name
        let last = all.iter().rev().find(|b| self.always(u, b));
        let outside = at.is_some_and(|(_, block)| all.iter().all(|b| b.foreign || u.frame(b.block) != u.frame(block)));
        let settled = last.is_some_and(|l| all.iter().all(|b| b.at <= l.at));
        if let (Some(b), true, true, true) = (last, outside, settled, all.len() > 1 && !all.iter().any(|b| b.foreign)) {
            if matches!(b.kind, B::Value { value: Some(e), .. } if matches!(u.expr(e).kind, E::Null)) {
                return (V::Blocked, false);
            }
        }
        // `from .x import *` after `from .y import f`: the later statement wins
        if u.lang == Lang::Python && owner == 0 && !u.stars.is_empty() {
            let after = |star: &StarImport| at.is_none_or(|(pos, block)| u.frame(block) != 0 || star.at <= pos)
                && !all.iter().any(|b| b.at > star.at && !b.foreign && self.always(u, b) && at.is_none_or(|(pos, block)| u.frame(block) != 0 || b.at <= pos));
            let mut later: Vec<&StarImport> = u.stars.iter().filter(|s| after(s)).collect();
            later.sort_by_key(|s| s.at);
            let mut given: Vec<(V, bool)> = Vec::new();
            for star in later {
                match self.brought(u, star, name, want) {
                    Brought::Value(v, alias) if self.always(u, &Bind { kind: B::Opaque, at: star.at, block: star.block, foreign: false }) => given.push((v, alias)),
                    Brought::Nothing => {}
                    Brought::Unread if !refused_star(name) => {}
                    _ => return (V::Blocked, false),
                }
            }
            // several that bring it: open
            if let Some(first) = given.pop() {
                return if given.iter().all(|v| same(&v.0, &first.0)) { first } else { (V::Blocked, false) };
            }
        }
        let reach = self.reaching(u, all, at);
        let mut values = Vec::new();
        let mut alias = false;
        // `def f(x=None): if x is None: x = C()`: what the caller passes is not read here
        if reach.binds.is_empty() && (u.lang != Lang::Python || matches!(u.scopes[owner as usize].kind, ScopeKind::Func(_))) {
            // the name is there and holds nothing yet
            return (V::Blocked, false);
        }
        let skipped = |b: &Bind| matches!(&b.kind, B::Param(f, i, _) if self.none_default(u, *f, *i));
        let several = reach.binds.iter().filter(|b| !skipped(b)).count() > 1;
        for b in reach.binds {
            let (v, a) = self.bound(u, owner, name, b, want, env);
            alias |= a;
            if matches!((&v, &b.kind), (V::Unknown, B::Param(f, i, _)) if self.none_default(u, *f, *i)) {
                continue;
            }
            // a parameter or loop variable of unknown type still hides the outer name
            let v = match v {
                V::Unknown if !matches!(b.kind, B::Value { .. } | B::Import { .. } | B::Same(_) | B::Param(..)) => V::Blocked,
                V::Unknown if matches!(&b.kind, B::Value { path, value: Some(e), .. } if !path.is_empty() && !self.of_module(u, *e)) => V::Blocked,
                V::Unknown if matches!(&b.kind, B::Param(f, _, path) if !path.is_empty() || u.func(*f).kind == FuncKind::Value) => V::Blocked,
                v => v,
            };
            // one value that is not read settles it: `node = node.parent` in a loop would be followed in every order
            if several && matches!(v, V::Blocked | V::Unknown) {
                return (V::Blocked, alias);
            }
            values.push(v);
        }
        let v = if values.len() == 1 { values.pop().unwrap() } else if values.is_empty() { V::Unknown } else { assigned(values) };
        (v, alias)
    }

    /// The other bindings of the name are assignments in the body of the function it is declared with.
    fn only_assigns_itself(&self, u: &Unit, owner: ScopeId, name: &str, f: FuncId, others: &[&Bind]) -> bool {
        let written: &[(u32, ScopeId)] = u.assignments.get(&(owner, name.to_owned())).map_or(&[], |all| all);
        others.len() == written.len() && written.iter().all(|(_, from)| u.scope_within(*from, u.func(f).scope))
    }

    /// `require('m')`, `await import('m')`: a member of a module that was not found.
    fn of_module(&self, u: &Unit, e: ExprId) -> bool {
        match u.expr(e).kind {
            E::Module(_) | E::Dynamic(_) => true,
            E::Await(inner) | E::Same(inner) => self.of_module(u, inner),
            _ => false,
        }
    }

    /// The value a write gives.
    pub(super) fn bound_value(&self, u: &Rc<Unit>, scope: ScopeId, b: &Bind, env: &Env) -> V {
        self.bound(u, scope, "", b, Want::Value, env).0
    }

    /// The value one binding gives.
    fn bound(&self, u: &Rc<Unit>, scope: ScopeId, name: &str, b: &Bind, want: Want, env: &Env) -> (V, bool) {
        match &b.kind {
            B::Opaque => (V::Blocked, false),
            B::Param(f, i, path) => (self.along(&self.parameter(u, *f, *i, env), path, u.lang), false),
            B::Value { ty, value, path } => {
                if want == Want::Type || ty.is_none() {
                    if let Some(e) = value {
                        if let (Want::Type, Some(t)) = (want, u.alias_types.get(e)) {
                            return (self.ty(u, *t, env), true);
                        }
                        if let E::Call { callee, .. } = &u.expr(*e).kind {
                            if matches!(&u.expr(*callee).kind, E::Name(n) | E::Attr(_, n) if n == "TypeVar") {
                                return (self.type_variable(u, scope, name, env), true);
                            }
                        }
                    }
                }
                let typed = ty.map(|t| self.ty(u, t, env)).filter(|v| !matches!(v, V::Ext(_)));
                let v = match (typed, value) {
                    (Some(v), _) => v,
                    (None, Some(e)) => match self.ex(u, *e, env) {
                        // `const f = require('./f')` names the function itself
                        v @ V::Func(_) if matches!(u.expr(*e).kind, E::Module(_)) && path.is_empty() => v,
                        v @ V::Func(_) => held(v),
                        V::List(items) if self.starts_collection(u, *e) => self.grown(u, scope, name, V::List(items), env),
                        V::Dict(k, v) if self.starts_collection(u, *e) => self.grown(u, scope, name, V::Dict(k, v), env),
                        v => v,
                    },
                    (None, None) => V::Null,
                };
                (self.along(&v, path, u.lang), false)
            }
            B::Iter { value, path } => {
                let item = self.iterate_in(&self.ex(u, *value, env), u.lang);
                (self.along(&item, path, u.lang), false)
            }
            B::With { value, path, is_async } => {
                let v = self.entered(&self.ex(u, *value, env), *is_async);
                (self.along(&v, path, u.lang), false)
            }
            B::Import { module, name } => self.imported(u, module, name.as_deref(), want),
            B::Func(f) => {
                if u.func(*f).kind == FuncKind::Signature && u.lang == Lang::Python {
                    return (V::Null, false);
                }
                // `@overload` headers written before a Python function
                let headers: Vec<FuncId> = if u.lang == Lang::Python {
                    u.scopes[scope as usize].binds.get(name).into_iter().flatten().filter_map(|b| if let B::Func(h) = b.kind { Some(h) } else { None })
                        .filter(|h| u.func(*h).kind == FuncKind::Signature).collect()
                } else {
                    Vec::new()
                };
                (V::Func(FuncRef { unit: u.clone(), id: *f, headers: Rc::new(headers), env: env.clone(), recv: None, direct: true }), false)
            }
            B::Class(c) => (V::Class(ClassRef { unit: u.clone(), id: *c, args: Rc::new(Vec::new()) }), false),
            B::Alias { ty, .. } => (self.ty(u, *ty, &None), true),
            B::TypeParam(..) => (self.type_variable(u, scope, name, env), true),
            B::Namespace(s) => (V::Space(u.clone(), *s), false),
            B::Same(e) => (self.ex(u, *e, env), false),
        }
    }

    fn imported(&self, u: &Rc<Unit>, module: &str, name: Option<&str>, want: Want) -> (V, bool) {
        if u.lang != Lang::Python {
            return match (self.script_module(&u.path, module, want), name) {
                (Found::File(_), None) => (self.module_value(u, module, ModuleUse::Import), false),
                (Found::File(file), Some(name)) => self.exported(&file, name, want),
                (Found::Outside, _) => (V::Foreign, false),
                (Found::Unclear, Some(name)) => {
                    // a package of the repository whose entry point is not read: its one declaration of that name
                    let index = self.module_index();
                    if let Some(target) = index.package_member(&u.path, module, name).and_then(|file| self.unit(&file)) {
                        return match self.name(&target, 0, name, None, Want::Type, &None) {
                            (V::Class(c), false) if want == Want::Type || !c.class().interface => (V::Class(c), false),
                            _ => match self.name(&target, 0, name, None, Want::Value, &None) {
                                (V::Func(f), false) if want == Want::Value => (V::Func(f), false),
                                _ => (V::Unknown, false),
                            },
                        };
                    }
                    // or what the index of its sources exports from elsewhere
                    match index.package_index(module) {
                        Some(file) if *file != *u.path => match self.exported(&file, name, want) {
                            (V::Blocked, _) => (V::Unknown, false),
                            found => found,
                        },
                        _ => (V::Unknown, false),
                    }
                }
                (Found::Unclear, None) => (V::Unknown, false),
            };
        }
        let file = self.python_module(&u.path, module);
        match (file, name) {
            (Found::File(file), None) => (V::Module(Some(file), module.into()), false),
            (Found::File(file), Some(name)) if *file == *u.path => {
                // `from . import name` in the package itself: its module of that name
                let dotted = if module.ends_with('.') { format!("{module}{name}") } else { format!("{module}.{name}") };
                match self.python_module(&u.path, &dotted) {
                    Found::File(sub) => (V::Module(Some(sub), dotted.as_str().into()), false),
                    _ => self.exported(&file, name, want),
                }
            }
            (Found::File(file), Some(name)) => self.exported(&file, name, want),
            (Found::Unclear, _) => (V::Unknown, false),
            (Found::Outside, None) => {
                // a directory without `__init__.py`: only its imported submodules are known
                let prefix = format!("{module}.");
                let known = u.submodules.iter().any(|m| m.starts_with(&prefix) && matches!(self.python_module(&u.path, m), Found::File(_)));
                (if known { V::Module(None, module.into()) } else { V::Ext(module.into()) }, false)
            }
            (Found::Outside, Some(name)) => {
                let dotted = if module.ends_with('.') { format!("{module}{name}") } else { format!("{module}.{name}") };
                match self.python_module(&u.path, &dotted) {
                    Found::File(file) => (V::Module(Some(file), dotted.as_str().into()), false),
                    Found::Unclear => (V::Unknown, false),
                    Found::Outside if module.starts_with('.') => (V::Unknown, false),
                    Found::Outside => (V::Ext(dotted.as_str().into()), false),
                }
            }
        }
    }

    /// `a.b` in a Python file that imports `a.b…`: the submodule, unless the package binds the name itself.
    pub(super) fn attr_in(&self, u: &Rc<Unit>, v: &V, name: &str) -> V {
        if let (V::Module(file, dotted), Lang::Python) = (v, u.lang) {
            if !dotted.is_empty() {
                let bound = file.as_deref().and_then(|f| self.unit(f)).is_some_and(|m| m.scopes[0].binds.contains_key(name));
                let sub = format!("{dotted}.{name}");
                let imported = u.submodules.iter().any(|m| *m == sub || m.starts_with(&format!("{sub}.")));
                if !bound && imported {
                    return match self.python_module(&u.path, &sub) {
                        Found::File(f) => V::Module(Some(f), sub.as_str().into()),
                        Found::Outside => V::Module(None, sub.as_str().into()),
                        Found::Unclear => V::Unknown,
                    };
                }
                if !bound {
                    // not imported here: the attribute may not exist
                    return match self.attr(v, name) {
                        V::Module(..) => V::Unknown,
                        other => other,
                    };
                }
            }
        }
        self.attr(v, name)
    }
}

/// The function an expression writes.
pub(super) fn written_function(u: &Unit, mut e: ExprId) -> Option<FuncId> {
    loop {
        match u.expr(e).kind {
            E::Same(inner) => e = inner,
            E::Func(f) => return Some(f),
            _ => return None,
        }
    }
}

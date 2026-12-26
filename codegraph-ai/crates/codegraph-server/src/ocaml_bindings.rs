// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! OCaml value sites
//! resolved by walking their scope from the inside out, as the compiler does, with what
//! the repository proves.
//!
//! The file models (`ocaml_model`) give every module its ordered items. A bare name meets
//! the expression-level opens of the site, then its local binder, then the structure items
//! before the site (values, opens, includes) module by module up to the unit. A qualified
//! name resolves its module path (local modules, opened modules, nested modules, units of
//! the same dune project) and looks the value up in that module, through aliases and
//! includes, filtered by the interface when the unit has one. An open or include whose
//! module is not known (external, functor application, first-class) stops a value lookup
//! (`external_open`); for module names it is assumed not to shadow repository modules
//! (A-OCAML-2). The initial environment opens `Stdlib`: when the project contains that unit
//! (the OCaml distribution), its values and modules are the outermost scope.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::ocaml_dune::{Dune, Kind, Member};

struct Module {
    name: String,
    parent: Option<usize>,
    kind: String,
    target: Option<Vec<String>>,
    params: Vec<String>,
    item: Option<usize>,
    constrained: bool,
    /// a signature module whose module type is not known (`module M : A.S`).
    opaque: bool,
    /// a member of the alias module dune generates for a wrapped library: the file of the
    /// library's module (kind `link`).
    link: Option<usize>,
}

struct ValueDef {
    name: String,
    module: usize,
    simple: bool,
    /// `open struct … end`: not exported.
    hidden: bool,
}

enum ItemKind {
    Value(usize),
    Open(Option<Vec<String>>),
    Include(Option<Vec<String>>, bool),
    Module(usize),
    Class(usize),
    /// `include S` in a signature, S a module type of the file.
    IncludeType(String),
}

/// A class: its instance variables (None: not known) and inherited class paths.
struct ClassDef {
    name: String,
    module: usize,
    instance: Option<Vec<String>>,
    inherits: Vec<Option<Vec<String>>>,
    /// the names of its methods, in source order
    methods: Vec<String>,
}

struct Item {
    module: usize,
    kind: ItemKind,
    group: usize,
    rec: bool,
    line: usize,
    /// the ppx_optcomp branches of the item, outermost first: (group, branch, directive line).
    cond: Vec<(usize, usize, usize)>,
    /// an open of an inline structure is visible up to this item.
    until: Option<usize>,
}

struct File {
    path: String,
    /// Directory of the file.
    path_dir: String,
    interface: bool,
    modules: Vec<Module>,
    values: Vec<ValueDef>,
    items: Vec<Item>,
    /// Items of each module in source order.
    module_items: Vec<Vec<usize>>,
    classes: Vec<ClassDef>,
    unit: String,
    project: PathBuf,
    /// the dune stanza that compiles the file.
    dune: Member,
    /// the module of a subdirectory of a library with `include_subdirs qualified` (no source
    /// file), visible from the stanza's files of its directory and below.
    namespace: bool,
}

/// A repository module: (file, module index).
type ModRef = (usize, usize);

#[derive(Clone)]
enum Lookup {
    Found(usize, usize), // (file, value)
    Stop(&'static str),
    Absent,
}

struct Ctx {
    files: Vec<File>,
    units: HashMap<(PathBuf, String), (Vec<usize>, Vec<usize>)>,
    values: Lookups,
    paths: HashMap<(usize, usize, usize, Vec<String>), (Result<ModRef, &'static str>, Option<Value>)>,
    in_progress: HashSet<(usize, usize, String, Option<(usize, Vec<(usize, usize)>)>)>,
    /// The submodules being looked for: units that include each other never end (`include B` in a, `include A` in b).
    looked_for: HashSet<(ModRef, String)>,
    /// Where the last lookup stopped (the item that is not provable): evidence of the
    /// reason, checked against the compiler's facts.
    blocker: Option<Value>,
    /// the dune stanzas of the projects.
    stanzas: Vec<super::ocaml_dune::Stanza>,
    /// the file and the ppx_optcomp branches of the site being resolved.
    site: Option<(usize, Vec<(usize, usize)>)>,
}

/// Cached value lookups: (file, module, name, the site's ppx_optcomp branches when its file has any).
type Lookups = HashMap<(usize, usize, String, Option<(usize, Vec<(usize, usize)>)>), (Lookup, Option<Value>)>;

fn strings(v: &Value) -> Option<Vec<String>> {
    v.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
}

/// The directory of the nearest `dune-project` above a file (the dune project), else the
/// file's directory.
fn project_of(path: &str, cache: &mut HashMap<PathBuf, PathBuf>) -> PathBuf {
    let dir = Path::new(path).parent().map(Path::to_path_buf).unwrap_or_default();
    if let Some(p) = cache.get(&dir) {
        return p.clone();
    }
    let mut cur = Some(dir.as_path());
    let mut found = None;
    while let Some(d) = cur {
        if d.join("dune-project").is_file() {
            found = Some(d.to_path_buf());
            break;
        }
        cur = d.parent();
    }
    let project = found.unwrap_or_else(|| dir.clone());
    cache.insert(dir, project.clone());
    project
}

fn parse_file(path: &str, model: &Value, project: PathBuf, unit: String) -> File {
    let modules: Vec<Module> = model["modules"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|m| Module {
                    name: m["name"].as_str().unwrap_or("").to_owned(),
                    parent: m["parent"].as_u64().map(|p| p as usize),
                    kind: m["kind"].as_str().unwrap_or("").to_owned(),
                    target: strings(&m["target"]),
                    params: strings(&m["params"]).unwrap_or_default(),
                    item: m["item"].as_u64().map(|i| i as usize),
                    constrained: m["constrained"].as_bool().unwrap_or(false),
                    opaque: m["opaque"].as_bool().unwrap_or(false),
                    link: None,
                })
                .collect()
        })
        .unwrap_or_default();
    let values: Vec<ValueDef> = model["values"]
        .as_array()
        .map(|a| a.iter().map(|v| ValueDef { name: v["name"].as_str().unwrap_or("").to_owned(), module: v["module"].as_u64().unwrap_or(0) as usize, simple: v["simple"].as_bool().unwrap_or(false), hidden: v["hidden"].as_bool().unwrap_or(false) }).collect())
        .unwrap_or_default();
    let items: Vec<Item> = model["items"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|i| Item {
                    module: i["module"].as_u64().unwrap_or(0) as usize,
                    kind: match i["kind"].as_str() {
                        Some("value") => ItemKind::Value(i["value"].as_u64().unwrap_or(0) as usize),
                        Some("open") => ItemKind::Open(strings(&i["path"])),
                        Some("include") => ItemKind::Include(strings(&i["path"]), i["inline"].as_bool().unwrap_or(false)),
                        Some("class") => ItemKind::Class(i["class"].as_u64().unwrap_or(0) as usize),
                        Some("include_type") => ItemKind::IncludeType(i["name"].as_str().unwrap_or("").to_owned()),
                        _ => ItemKind::Module(i["defines"].as_u64().unwrap_or(0) as usize),
                    },
                    group: i["group"].as_u64().unwrap_or(0) as usize,
                    rec: i["rec"].as_bool().unwrap_or(false),
                    line: i["line"].as_u64().unwrap_or(0) as usize,
                    cond: i["cond"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|c| Some((c[0].as_u64()? as usize, c[1].as_u64()? as usize, c[2].as_u64()? as usize))).collect())
                        .unwrap_or_default(),
                    until: i["until"].as_u64().map(|u| u as usize),
                })
                .collect()
        })
        .unwrap_or_default();
    let classes: Vec<ClassDef> = model["classes"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|c| ClassDef {
                    name: c["name"].as_str().unwrap_or("").to_owned(),
                    module: c["module"].as_u64().unwrap_or(0) as usize,
                    instance: strings(&c["instance"]),
                    inherits: c["inherits"].as_array().map(|v| v.iter().map(strings).collect()).unwrap_or_default(),
                    methods: c["methods"].as_array().map(|v| v.iter().filter_map(|m| m["name"].as_str().map(str::to_owned)).collect()).unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();
    let mut module_items = vec![Vec::new(); modules.len()];
    for (index, item) in items.iter().enumerate() {
        if item.module < module_items.len() {
            module_items[item.module].push(index);
        }
    }
    File { path: path.to_owned(), classes, path_dir: Path::new(path).parent().map(|d| d.display().to_string()).unwrap_or_default(), interface: model["interface"].as_bool().unwrap_or(false), modules, values, items, module_items, unit, project, dune: Member::Unmanaged, namespace: false }
}

impl Ctx {
    /// The implementation and interface files of a unit of a project. A mangled name
    /// `P__M` that no file has (the units of the stdlib and of dune wrapped libraries) is
    /// the unit `M` in the directory of unit `P`, or the only unit `M` of the project.
    fn unit(&self, project: &Path, name: &str, from: Option<usize>) -> Result<(Option<usize>, Option<usize>), &'static str> {
        let Some((impls, intfs)) = self.units.get(&(project.to_path_buf(), name.to_owned())) else {
            if let Some((prefix, member)) = name.rsplit_once("__").filter(|(p, m)| !p.is_empty() && !m.is_empty()) {
                let mut chars = member.chars();
                let member: String = chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default();
                let Some((impls, intfs)) = self.units.get(&(project.to_path_buf(), member)) else { return Err("external") };
                let dir = |f: &usize| Path::new(&self.files[*f].path_dir).to_path_buf();
                let prefix_dir = self.units.get(&(project.to_path_buf(), prefix.to_owned())).and_then(|(i, n)| i.first().or(n.first()).map(dir));
                let pick = |files: &Vec<usize>| -> Result<Option<usize>, &'static str> {
                    let chosen: Vec<usize> = match &prefix_dir {
                        Some(d) => files.iter().copied().filter(|f| dir(f) == *d).collect(),
                        None => files.clone(),
                    };
                    match chosen.as_slice() {
                        [] => Ok(None),
                        [one] => Ok(Some(*one)),
                        _ => Err("ambiguous"),
                    }
                };
                let (i, n) = (pick(impls)?, pick(intfs)?);
                return if i.is_none() && n.is_none() { Err("external") } else { Ok((i, n)) };
            }
            return Err("external");
        };
        // the units a file of another directory sees
        let (impls, intfs): (Vec<usize>, Vec<usize>) = match from {
            Some(f) => (impls.iter().copied().filter(|&c| self.dune_visible(c, f)).collect(), intfs.iter().copied().filter(|&c| self.dune_visible(c, f)).collect()),
            None => (impls.clone(), intfs.clone()),
        };
        if impls.len() > 1 || intfs.len() > 1 {
            return Err("ambiguous");
        }
        if impls.is_empty() && intfs.is_empty() {
            return Err("external");
        }
        Ok((impls.first().copied(), intfs.first().copied()))
    }

    /// whether unit file `candidate` is visible from file `from` in the dune view: a module of
    /// an unwrapped library, the main module of a wrapped one, a module of the same stanza (with
    /// `include_subdirs qualified`, of the directory of `from` or above), or a file dune does not manage.
    fn dune_visible(&self, candidate: usize, from: usize) -> bool {
        let (c, f) = (&self.files[candidate], &self.files[from]);
        if c.path_dir == f.path_dir && !c.namespace {
            return true;
        }
        match c.dune {
            Member::Unmanaged | Member::Unknown => true,
            Member::NotCompiled => false,
            Member::Stanza(s) => {
                let stanza = &self.stanzas[s];
                if f.dune == Member::Stanza(s) {
                    // with `include_subdirs qualified`, the module named like its subdirectory is the directory's
                    // module, seen from the parent directory and below
                    let c_dir = Path::new(&c.path_dir);
                    let dir_main = stanza.qualified
                        && c_dir != stanza.owner
                        && c_dir.file_name().is_some_and(|n| capitalized(&n.to_string_lossy()) == c.unit);
                    if dir_main {
                        return c_dir.parent().is_some_and(|p| Path::new(&f.path_dir).starts_with(p));
                    }
                    return !stanza.qualified || Path::new(&f.path_dir).starts_with(&c.path_dir);
                }
                if c.namespace {
                    return false;
                }
                stanza.kind == Kind::Library
                    && (!stanza.wrapped || stanza.name.as_deref().is_some_and(|n| super::ocaml_dune::module_key(n) == super::ocaml_dune::module_key(&c.unit)))
            }
        }
    }

    /// The unit `name` of the file's own directory, if there is exactly one.
    fn local_unit(&self, file: usize, name: &str) -> Option<ModRef> {
        // a unit does not see itself (`Bigarray` in bigarray.ml is another module)
        if self.files[file].unit == name {
            return None;
        }
        let project = self.files[file].project.clone();
        let dir = &self.files[file].path_dir;
        let (impls, intfs) = self.units.get(&(project, name.to_owned()))?;
        let local = |files: &Vec<usize>| -> Vec<usize> { files.iter().copied().filter(|f| self.files[*f].path_dir == *dir).collect() };
        match (local(impls).as_slice(), local(intfs).as_slice()) {
            ([i], [] | [_]) => Some((*i, 0)),
            ([], [n]) => Some((*n, 0)),
            _ => None,
        }
    }

    /// A unit seen from a file: a unit of the same directory first (the compiler searches
    /// the current directory first; a dune library is a directory), then the project's.
    fn unit_from(&self, file: usize, name: &str) -> Result<(Option<usize>, Option<usize>), &'static str> {
        let project = self.files[file].project.clone();
        let dir = self.files[file].path_dir.clone();
        if let Some((impls, intfs)) = self.units.get(&(project.clone(), name.to_owned())) {
            let local = |files: &Vec<usize>| -> Vec<usize> { files.iter().copied().filter(|f| self.files[*f].path_dir == dir).collect() };
            let (i, n) = (local(impls), local(intfs));
            if i.len() <= 1 && n.len() <= 1 && !(i.is_empty() && n.is_empty()) {
                return Ok((i.first().copied(), n.first().copied()));
            }
        }
        self.unit(&project, name, Some(file))
    }

    /// Items of `module` visible from item `limit` (those before it; the bindings of a
    /// recursive group see each other).
    fn visible(&self, file: usize, module: usize, limit: Option<usize>) -> Vec<usize> {
        let f = &self.files[file];
        // an open of an inline structure is seen only from the items of that structure
        let Some(limit) = limit else { return f.module_items[module].iter().copied().filter(|&i| f.items[i].until.is_none()).collect() };
        let (group, rec) = (f.items[limit].group, f.items[limit].rec);
        f.module_items[module]
            .iter()
            .copied()
            .filter(|&i| (i < limit || (rec && f.items[i].group == group)) && f.items[i].until.is_none_or(|u| limit <= u))
            .collect()
    }

    /// Record the item a lookup stops at (the first, i.e. the deepest, is kept).
    fn block(&mut self, file: usize, item: usize) {
        if self.blocker.is_none() {
            let f = &self.files[file];
            let kind = match f.items[item].kind {
                ItemKind::Open(_) => "open",
                ItemKind::Include(..) | ItemKind::IncludeType(_) => "include",
                ItemKind::Module(_) => "module",
                _ => "item",
            };
            self.blocker = Some(serde_json::json!({"file": f.path, "line": f.items[item].line, "item": kind}));
        }
    }

    /// Record a module definition a lookup stops at (functor, application, constraint).
    fn block_module(&mut self, r: ModRef) {
        if let Some(item) = self.files[r.0].modules[r.1].item {
            self.block(r.0, item);
        }
    }

    /// Resolve a module name from a structure context (module, item) outward.
    fn module_name(&mut self, file: usize, module: usize, limit: Option<usize>, name: &str) -> Result<ModRef, &'static str> {
        let mut m = module;
        let mut limit = limit;
        // the first open or include skipped without proof that it does not define the name
        let mut unproven: Option<Value> = None;
        loop {
            for i in self.visible(file, m, limit).into_iter().rev() {
                // a module, open or include of a ppx_optcomp branch the site is not in may define the name
                // a module type is not a module
                let is_module = |mm: usize| self.files[file].modules[mm].name == name && self.files[file].modules[mm].kind != "module_type";
                let relevant = match &self.files[file].items[i].kind {
                    ItemKind::Module(mm) => is_module(*mm),
                    ItemKind::Open(_) | ItemKind::Include(_, false) => true,
                    _ => false,
                };
                if relevant && self.conditional(file, i) {
                    return Err("conditional");
                }
                let target = match &self.files[file].items[i].kind {
                    ItemKind::Module(mm) => {
                        if self.files[file].modules[*mm].name == name && self.files[file].modules[*mm].kind != "module_type" {
                            return Ok((file, *mm));
                        }
                        continue;
                    }
                    ItemKind::Open(Some(p)) | ItemKind::Include(Some(p), false) => p.clone(),
                    // not known: assumed not to define repository modules (A-OCAML-2)
                    ItemKind::Open(None) | ItemKind::Include(None, false) => {
                        unproven.get_or_insert_with(|| self.item_evidence(file, i));
                        continue;
                    }
                    _ => continue,
                };
                // a failure here is not evidence (A-OCAML-2): keep the blocker as it was
                let saved = self.blocker.clone();
                self.blocker = None;
                match self.path(file, m, Some(i), &target) {
                    Ok(r) => match self.submodule(r, name, file) {
                        Ok(found) => return Ok(found),
                        Err("not_found") => {}
                        // the deepest evidence of the failure (an include of the opened module), else the open
                        Err(_) => {
                            let evidence = self.blocker.take().unwrap_or_else(|| self.item_evidence(file, i));
                            unproven.get_or_insert(evidence);
                        }
                    },
                    Err(_) => {
                        let evidence = self.blocker.take().unwrap_or_else(|| self.item_evidence(file, i));
                        unproven.get_or_insert(evidence);
                    }
                }
                self.blocker = saved;
            }
            if self.files[file].modules[m].params.iter().any(|p| p == name) {
                if self.blocker.is_none() {
                    self.blocker = Some(serde_json::json!({"functorParameter": name, "file": self.files[file].path}));
                }
                return Err("opaque_module");
            }
            match self.files[file].modules[m].parent {
                Some(p) => {
                    limit = self.files[file].modules[m].item;
                    m = p;
                }
                None => break,
            }
        }
        // a name not found after an open or include that may define it is not external
        match self.module_name_global(file, name) {
            Err("external") if unproven.is_some() => {
                if self.blocker.is_none() {
                    self.blocker = unproven;
                }
                Err("external_open")
            }
            other => other,
        }
    }

    /// The evidence of a blocking item (as `block`).
    fn item_evidence(&self, file: usize, item: usize) -> Value {
        let f = &self.files[file];
        let kind = match f.items[item].kind {
            ItemKind::Open(_) => "open",
            ItemKind::Include(..) | ItemKind::IncludeType(_) => "include",
            ItemKind::Module(_) => "module",
            _ => "item",
        };
        serde_json::json!({"file": f.path, "line": f.items[item].line, "item": kind})
    }

    /// A module name outside the structures of the file: the file's directory, the initial Stdlib, the units.
    fn module_name_global(&mut self, file: usize, name: &str) -> Result<ModRef, &'static str> {
        // a unit of the load path (the file's directory) shadows the submodules of the
        // initial Stdlib (rule 7, as libraries defining `Option`)
        if let Some(found) = self.local_unit(file, name) {
            return Ok(found);
        }
        // the initial environment opens Stdlib (rule 7)
        if let Some(stdlib) = self.stdlib(file) {
            let saved = self.blocker.clone();
            if let Ok(found) = self.submodule(stdlib, name, file) {
                return Ok(found);
            }
            self.blocker = saved;
        }
        // the unit's own name designates another unit (a unit does not see itself)
        if self.files[file].unit == name {
            let project = self.files[file].project.clone();
            let dir = self.files[file].path_dir.clone();
            let others = self.units.get(&(project, name.to_owned())).map(|(i, n)| {
                let keep = |v: &Vec<usize>| -> Vec<usize> { v.iter().copied().filter(|f| self.files[*f].path_dir != dir && self.dune_visible(*f, file)).collect() };
                (keep(i), keep(n))
            });
            return match others {
                Some((i, n)) if i.len() <= 1 && n.len() <= 1 && !(i.is_empty() && n.is_empty()) => Ok((i.first().or(n.first()).copied().unwrap(), 0)),
                Some((i, n)) if i.len() > 1 || n.len() > 1 => Err("ambiguous"),
                _ => Err("external"),
            };
        }
        let (implementation, interface) = match self.unit_from(file, name) {
            Ok(u) => u,
            Err(e) => {
                if e == "ambiguous" && self.blocker.is_none() {
                    self.blocker = Some(serde_json::json!({"ambiguousUnit": name, "file": self.files[file].path}));
                }
                return Err(e);
            }
        };
        match implementation.or(interface) {
            Some(f) => Ok((f, 0)),
            None => Err("external"),
        }
    }

    /// The Stdlib unit of the project, opened by the initial environment of every other
    /// unit; None when the project does not contain it.
    fn stdlib(&self, file: usize) -> Option<ModRef> {
        if self.files[file].unit == "Stdlib" {
            return None;
        }
        match self.unit_from(file, "Stdlib") {
            Ok((Some(i), _)) => Some((i, 0)),
            Ok((None, Some(i))) => Some((i, 0)),
            _ => None,
        }
    }

    /// Resolve a module path from a structure context.
    fn path(&mut self, file: usize, module: usize, limit: Option<usize>, path: &[String]) -> Result<ModRef, &'static str> {
        let key = (file, module, limit.unwrap_or(usize::MAX), path.to_vec());
        if let Some((done, blocker)) = self.paths.get(&key).cloned() {
            if done.is_err() && self.blocker.is_none() {
                self.blocker = blocker;
            }
            return done;
        }
        self.paths.insert(key.clone(), (Err("opaque_module"), Some(serde_json::json!({"cycle": "path", "file": self.files[file].path, "path": path})))); // cycle guard
        let outer = self.blocker.take();
        let result = (|| {
            let mut current = self.module_name(file, module, limit, &path[0])?;
            for component in &path[1..] {
                current = self.submodule(current, component, file)?;
            }
            Ok(current)
        })();
        let blocker = self.blocker.take();
        self.blocker = outer.or_else(|| if result.is_err() { blocker.clone() } else { None });
        self.paths.insert(key, (result, if result.is_err() { blocker } else { None }));
        result
    }

    /// Follow aliases to the module that has the contents.
    fn deref(&mut self, r: ModRef) -> Result<ModRef, &'static str> {
        let mut r = r;
        for _ in 0..32 {
            let m = &self.files[r.0].modules[r.1];
            match m.kind.as_str() {
                "alias" => {
                    let Some(target) = m.target.clone() else { return Err("opaque_module") };
                    // `module rec … and M : sig … end = M`: the module is its signature, not an alias
                    if m.constrained && target.len() == 1 && target[0] == m.name {
                        self.block_module(r);
                        return Err("opaque_module");
                    }
                    let (parent, item) = (m.parent.unwrap_or(0), m.item);
                    r = match self.path(r.0, parent, item, &target) {
                        Ok(found) => found,
                        // an alias of a module outside the repository (or that dune generates) is not known
                        Err("external" | "not_found") => {
                            self.block_module(r);
                            return Err("opaque_module");
                        }
                        Err(e) => return Err(e),
                    };
                }
                // a member of a dune alias module
                "link" => {
                    let Some(f) = m.link else { return Err("opaque_module") };
                    r = (f, 0);
                }
                "unit" | "interface" | "module" | "signature" => return Ok(r),
                // `module M = F(X)`: what M contains is the body of F
                "functor_application" => {
                    let Some(target) = m.target.clone() else { return Err("opaque_module") };
                    let (parent, item) = (m.parent.unwrap_or(0), m.item);
                    let mut functor = self.path(r.0, parent, item, &target).map_err(|_| "opaque_module")?;
                    for _ in 0..8 {
                        let f = &self.files[functor.0].modules[functor.1];
                        match (f.kind.as_str(), f.target.clone()) {
                            ("functor", _) if !f.constrained => return Ok(functor),
                            ("alias", Some(target)) => {
                                let (parent, item) = (f.parent.unwrap_or(0), f.item);
                                functor = self.path(functor.0, parent, item, &target).map_err(|_| "opaque_module")?;
                            }
                            _ => break,
                        }
                    }
                    self.block_module(r);
                    return Err("opaque_module");
                }
                _ => {
                    self.block_module(r);
                    return Err("opaque_module");
                }
            }
        }
        Err("opaque_module")
    }

    /// The submodule `name` of a module (its interface, when it has one, must declare it).
    fn submodule(&mut self, r: ModRef, name: &str, from: usize) -> Result<ModRef, &'static str> {
        let (file, module) = self.deref(r)?;
        let key = ((file, module), name.to_owned());
        if !self.looked_for.insert(key.clone()) {
            return Err("opaque_module");
        }
        let found = self.submodule_of(file, module, name, from);
        self.looked_for.remove(&key);
        found
    }

    fn submodule_of(&mut self, file: usize, module: usize, name: &str, from: usize) -> Result<ModRef, &'static str> {
        if let Some((intf, m)) = self.interface_of((file, module)).filter(|_| from != file) {
            if !self.declares_module(intf, m, name, 0)? {
                return Err("not_found");
            }
        }
        for i in self.files[file].module_items[module].clone().into_iter().rev() {
            // the same for the submodules of a module
            let relevant = match &self.files[file].items[i].kind {
                ItemKind::Module(mm) => self.files[file].modules[*mm].name == name && self.files[file].modules[*mm].kind != "module_type",
                ItemKind::Include(_, false) => true,
                _ => false,
            };
            if relevant && self.conditional(file, i) {
                return Err("conditional");
            }
            let target = match &self.files[file].items[i].kind {
                // a module type is not a module
                ItemKind::Module(mm) => {
                    if self.files[file].modules[*mm].name == name && self.files[file].modules[*mm].kind != "module_type" {
                        return Ok((file, *mm));
                    }
                    continue;
                }
                ItemKind::Include(Some(p), false) => p.clone(),
                // an include whose contents are not known may define the submodule
                ItemKind::Include(None, false) => {
                    self.block(file, i);
                    return Err("opaque_module");
                }
                _ => continue,
            };
            let included = match self.path(file, module, Some(i), &target) {
                Ok(m) => m,
                Err(e) => {
                    self.block(file, i);
                    // an include of a module that is not in the repository may define the submodule
                    return Err(if matches!(e, "external" | "not_found") { "external_open" } else { e });
                }
            };
            match self.submodule(included, name, file) {
                Ok(found) => return Ok(found),
                Err("not_found") => continue,
                Err(e) => return Err(e),
            }
        }
        // a unit implemented elsewhere: its interface
        if module == 0 && self.files[file].interface {
            return Err("not_found");
        }
        Err("not_found")
    }

    /// whether item `i` of `file` is in a ppx_optcomp branch that the site being resolved is
    /// not in (another file, or outside that branch); the directive that opens the branch is then the evidence.
    fn conditional(&mut self, file: usize, i: usize) -> bool {
        let cond = &self.files[file].items[i].cond;
        if cond.is_empty() {
            return false;
        }
        let visible = self.site.as_ref().is_some_and(|(f, site)| *f == file && cond.len() <= site.len() && cond.iter().zip(site).all(|(&(g, b, _), &(sg, sb))| g == sg && b == sb));
        if !visible && self.blocker.is_none() {
            let line = cond.last().map(|c| c.2).unwrap_or(0);
            self.blocker = Some(serde_json::json!({"file": self.files[file].path, "line": line, "item": "conditional"}));
        }
        !visible
    }

    /// Whether signature module `m` of `file` declares the submodule `name`: directly, or through
    /// `include S` of a module type of the file; a signature or include whose
    /// contents are not known stops the lookup.
    fn declares_module(&mut self, file: usize, m: usize, name: &str, depth: usize) -> Result<bool, &'static str> {
        if self.files[file].modules[m].opaque {
            self.block_module((file, m));
            return Err("opaque_module");
        }
        if depth > 16 {
            return Err("opaque_module");
        }
        // a signature does not declare a module name twice: a direct declaration is enough
        if self.files[file].module_items[m].iter().any(|&i| matches!(self.files[file].items[i].kind, ItemKind::Module(mm) if self.files[file].modules[mm].name == name && self.files[file].modules[mm].kind != "module_type")) {
            return Ok(true);
        }
        for i in self.files[file].module_items[m].clone().into_iter().rev() {
            match &self.files[file].items[i].kind {
                ItemKind::Module(mm) if self.files[file].modules[*mm].name == name && self.files[file].modules[*mm].kind != "module_type" => return Ok(true),
                ItemKind::IncludeType(type_name) => {
                    let type_name = type_name.clone();
                    match self.module_type_before(file, m, i, &type_name) {
                        Some(mt) => {
                            if self.declares_module(file, mt, name, depth + 1)? {
                                return Ok(true);
                            }
                        }
                        None => {
                            self.block(file, i);
                            return Err("external_open");
                        }
                    }
                }
                ItemKind::Include(_, false) => {
                    self.block(file, i);
                    return Err("external_open");
                }
                _ => {}
            }
        }
        Ok(false)
    }

    /// The module type `type_name` of the file declared before item `limit` of module `module`,
    /// or in an enclosing signature.
    fn module_type_before(&self, file: usize, module: usize, limit: usize, type_name: &str) -> Option<usize> {
        let find = |m: usize, limit: Option<usize>| {
            self.visible(file, m, limit).into_iter().rev().find_map(|j| match self.files[file].items[j].kind {
                ItemKind::Module(mm) if self.files[file].modules[mm].kind == "module_type" && self.files[file].modules[mm].name == type_name => Some(mm),
                _ => None,
            })
        };
        if let Some(mt) = find(module, Some(limit)) {
            return Some(mt);
        }
        let mut m = self.files[file].modules[module].parent;
        let mut limit = self.files[file].modules[module].item;
        while let Some(p) = m {
            if let Some(mt) = find(p, limit) {
                return Some(mt);
            }
            limit = self.files[file].modules[p].item;
            m = self.files[file].modules[p].parent;
        }
        None
    }

    /// A value an open or include supplies: a module defined with a signature constraint
    /// exports what the signature declares, which its structure does not prove.
    fn supplied(&mut self, r: ModRef, name: &str, from: usize) -> Lookup {
        let found = self.value(r, name, from);
        if let Lookup::Found(..) = found {
            if let Ok(d) = self.deref(r) {
                if self.files[d.0].modules[d.1].constrained {
                    self.block_module(d);
                    return Lookup::Stop("opaque_module");
                }
            }
        }
        found
    }

    /// The interface counterpart of a module of an implementation (same name chain).
    fn interface_of(&self, r: ModRef) -> Option<ModRef> {
        let f = &self.files[r.0];
        if f.interface {
            return None;
        }
        let (_, intf) = self.unit_from(r.0, &f.unit).ok()?;
        let intf = intf?;
        let mut chain = Vec::new();
        let mut m = Some(r.1);
        while let Some(i) = m {
            if f.modules[i].parent.is_some() {
                chain.push(f.modules[i].name.clone());
            }
            m = f.modules[i].parent;
        }
        chain.reverse();
        let g = &self.files[intf];
        let mut cur = 0usize;
        for name in chain {
            cur = g.modules.iter().position(|mm| mm.parent == Some(cur) && mm.name == name && mm.kind != "module_type")?;
        }
        Some((intf, cur))
    }

    /// A value of a module (its interface filters an implementation seen from another file).
    fn value(&mut self, r: ModRef, name: &str, from: usize) -> Lookup {
        let r = match self.deref(r) {
            Ok(r) => r,
            Err(e) => return Lookup::Stop(if e == "opaque_module" { "opaque_module" } else { "external_open" }),
        };
        // an interface file: the implementation defines the value
        if self.files[r.0].interface {
            let f = &self.files[r.0];
            let unit = f.unit.clone();
            let (implementation, _) = match self.unit_from(r.0, &unit) {
                Ok(u) => u,
                Err(e) => return Lookup::Stop(e),
            };
            // an interface without an implementation next to it (shared by several
            // directories): the only implementation of the project, else ambiguous
            let implementation = match implementation {
                Some(i) => Some(i),
                None => {
                    let key = (self.files[r.0].project.clone(), unit.clone());
                    match self.units.get(&key).map(|(impls, _)| impls.as_slice()) {
                        Some([one]) => Some(*one),
                        Some([_, _, ..]) => {
                            if self.blocker.is_none() {
                                self.blocker = Some(serde_json::json!({"ambiguousUnit": unit, "file": self.files[r.0].path}));
                            }
                            return Lookup::Stop("ambiguous");
                        }
                        _ => None,
                    }
                }
            };
            return match self.own_value(r, name) {
                Lookup::Found(..) => match implementation {
                    Some(i) => match self.implementation_module(r, i) {
                        Some(m) => match self.own_value(m, name) {
                            Lookup::Absent => Lookup::Stop("no_definition"),
                            other => other,
                        },
                        None => Lookup::Stop("no_definition"),
                    },
                    None => Lookup::Stop("no_definition"),
                },
                other => other,
            };
        }
        if let Some(intf) = self.interface_of(r).filter(|_| from != r.0) {
            match self.own_value(intf, name) {
                Lookup::Found(..) => {}
                other => return other,
            }
            return match self.own_value(r, name) {
                Lookup::Absent => Lookup::Stop("no_definition"),
                other => other,
            };
        }
        self.own_value(r, name)
    }

    /// The module of implementation file `implementation` with the name chain of an
    /// interface module.
    fn implementation_module(&self, r: ModRef, implementation: usize) -> Option<ModRef> {
        let f = &self.files[r.0];
        let mut chain = Vec::new();
        let mut m = Some(r.1);
        while let Some(i) = m {
            if f.modules[i].parent.is_some() {
                chain.push(f.modules[i].name.clone());
            }
            m = f.modules[i].parent;
        }
        chain.reverse();
        let g = &self.files[implementation];
        let mut cur = 0usize;
        for name in chain {
            cur = g.modules.iter().position(|mm| mm.parent == Some(cur) && mm.name == name && mm.kind != "module_type")?;
        }
        Some((implementation, cur))
    }

    /// A value among a module's own items, from the last (no interface filter).
    fn own_value(&mut self, r: ModRef, name: &str) -> Lookup {
        // a lookup may see a conditional item only from a site of its file and branch
        let branches = self.site.clone().filter(|(f, _)| self.files[*f].items.iter().any(|it| !it.cond.is_empty()));
        let key = (r.0, r.1, name.to_owned(), branches);
        if let Some((done, blocker)) = self.values.get(&key).cloned() {
            if self.blocker.is_none() {
                self.blocker = blocker;
            }
            return done;
        }
        if !self.in_progress.insert(key.clone()) {
            if self.blocker.is_none() {
                self.blocker = Some(serde_json::json!({"cycle": "value", "file": self.files[r.0].path, "name": name}));
            }
            return Lookup::Stop("opaque_module");
        }
        let outer = self.blocker.take();
        let result = self.own_value_walk(r, name, None, false);
        let blocker = self.blocker.take();
        self.blocker = outer.or_else(|| blocker.clone());
        self.in_progress.remove(&key);
        self.values.insert(key, (result.clone(), blocker));
        result
    }

    /// Walk items of a module from the last visible one: values define, includes and (when
    /// `opens`) opens supply.
    fn own_value_walk(&mut self, r: ModRef, name: &str, limit: Option<usize>, scope: bool) -> Lookup {
        let (file, module) = r;
        // the declared contents of the module are not known
        if self.files[file].modules[module].opaque {
            self.block_module(r);
            return Lookup::Stop("opaque_module");
        }
        let visible = self.visible(file, module, limit);
        for i in visible.into_iter().rev() {
            // an open or include of a branch the site is not in may supply the name
            let supplier = match self.files[file].items[i].kind {
                ItemKind::Open(_) => scope,
                ItemKind::Include(_, inline) => !inline,
                ItemKind::IncludeType(_) => true,
                _ => false,
            };
            if supplier && self.conditional(file, i) {
                return Lookup::Stop("conditional");
            }
            let target = match &self.files[file].items[i].kind {
                ItemKind::Value(v) => {
                    let v = *v;
                    let def = &self.files[file].values[v];
                    if def.name == name && (scope || !def.hidden) {
                        let simple = def.simple;
                        if self.conditional(file, i) {
                            return Lookup::Stop("conditional");
                        }
                        return if simple { Lookup::Found(file, v) } else { Lookup::Stop("pattern_binding") };
                    }
                    continue;
                }
                ItemKind::Module(_) | ItemKind::Class(_) | ItemKind::Include(None, true) => continue,
                ItemKind::IncludeType(type_name) => {
                    // the module type of the file declared before the include
                    let type_name = type_name.clone();
                    let found = self.visible(file, module, Some(i)).into_iter().rev().find_map(|j| match self.files[file].items[j].kind {
                        ItemKind::Module(mm) if self.files[file].modules[mm].kind == "module_type" && self.files[file].modules[mm].name == type_name => Some(mm),
                        _ => None,
                    });
                    let found = found.or_else(|| {
                        // or of an enclosing signature
                        let mut m = self.files[file].modules[module].parent;
                        let mut limit = self.files[file].modules[module].item;
                        while let Some(p) = m {
                            if let Some(mm) = self.visible(file, p, limit).into_iter().rev().find_map(|j| match self.files[file].items[j].kind {
                                ItemKind::Module(mm) if self.files[file].modules[mm].kind == "module_type" && self.files[file].modules[mm].name == type_name => Some(mm),
                                _ => None,
                            }) {
                                return Some(mm);
                            }
                            limit = self.files[file].modules[p].item;
                            m = self.files[file].modules[p].parent;
                        }
                        None
                    });
                    match found {
                        Some(mt) => match self.own_value((file, mt), name) {
                            Lookup::Absent => continue,
                            other => return other,
                        },
                        None => {
                            self.block(file, i);
                            return Lookup::Stop("external_open");
                        }
                    }
                }
                ItemKind::Open(_) if !scope => continue,
                ItemKind::Open(None) | ItemKind::Include(None, false) => {
                    self.block(file, i);
                    return Lookup::Stop("external_open");
                }
                ItemKind::Open(Some(p)) | ItemKind::Include(Some(p), _) => p.clone(),
            };
            let supplier = match self.path(file, module, Some(i), &target) {
                Ok(s) => s,
                Err(_) => {
                    self.block(file, i);
                    return Lookup::Stop("external_open");
                }
            };
            match self.supplied(supplier, name, file) {
                Lookup::Absent => continue,
                other => return other,
            }
        }
        Lookup::Absent
    }

    /// A class of a module (its own items and includes, from the last).
    fn class_in_module(&mut self, r: ModRef, name: &str, depth: usize) -> Option<(usize, usize)> {
        let (file, module) = self.deref(r).ok()?;
        self.class_walk(file, module, None, name, false, depth)
    }

    /// Walk the visible items of a module for a class (opens too when `scope`).
    fn class_walk(&mut self, file: usize, module: usize, limit: Option<usize>, name: &str, scope: bool, depth: usize) -> Option<(usize, usize)> {
        if depth > 16 {
            return None;
        }
        for i in self.visible(file, module, limit).into_iter().rev() {
            let target = match &self.files[file].items[i].kind {
                ItemKind::Class(c) => {
                    if self.files[file].classes[*c].name == name {
                        return Some((file, *c));
                    }
                    continue;
                }
                ItemKind::Include(Some(p), false) => p.clone(),
                ItemKind::Open(Some(p)) if scope => p.clone(),
                ItemKind::Include(None, false) => return None,
                ItemKind::Open(None) if scope => return None,
                _ => continue,
            };
            let supplier = self.path(file, module, Some(i), &target).ok()?;
            if let Some(found) = self.class_in_module(supplier, name, depth + 1) {
                return Some(found);
            }
        }
        None
    }

    /// A class path seen from a structure context.
    fn class_path(&mut self, file: usize, module: usize, limit: Option<usize>, path: &[String], depth: usize) -> Option<(usize, usize)> {
        let (name, modules) = path.split_last()?;
        if !modules.is_empty() {
            let r = self.path(file, module, limit, modules).ok()?;
            return self.class_in_module(r, name, depth);
        }
        let mut m = module;
        let mut limit = limit;
        loop {
            if let Some(found) = self.class_walk(file, m, limit, name, true, depth) {
                return Some(found);
            }
            match self.files[file].modules[m].parent {
                Some(p) => {
                    limit = self.files[file].modules[m].item;
                    m = p;
                }
                None => return None,
            }
        }
    }

    /// the method of a class (its last definition, else the last ancestor's that has it).
    fn method(&mut self, class: (usize, usize), name: &str, depth: usize) -> Result<(usize, usize, usize), &'static str> {
        let (file, c) = class;
        let (inherits, module) = {
            let class = &self.files[file].classes[c];
            if let Some(m) = class.methods.iter().rposition(|m| m == name) {
                return Ok((file, c, m));
            }
            (class.inherits.clone(), class.module)
        };
        let item = self.files[file].items.iter().position(|i| matches!(i.kind, ItemKind::Class(k) if k == c));
        for path in inherits.iter().rev() {
            let parent = path.as_ref().filter(|_| depth < 16).and_then(|p| self.class_path(file, module, item, p, depth)).ok_or("external_class")?;
            match self.method(parent, name, depth + 1) {
                Err("not_found") => {}
                found => return found,
            }
        }
        Err("not_found")
    }

    /// the target of `o#m`.
    fn invocation(&mut self, file: usize, module: usize, item: Option<usize>, opened: bool, object: &Value, name: &str) -> Result<(usize, usize, usize), &'static str> {
        if let Some(own) = object["own"].as_u64() {
            let found = self.method((file, own as usize), name, 0)?;
            // an object of a class that inherits this one may have its own
            let redefined = self.files.iter().enumerate().flat_map(|(f, x)| x.classes.iter().enumerate().map(move |(c, k)| ((f, c), k)))
                .any(|(id, k)| id != (found.0, found.1) && id != (file, own as usize) && !k.inherits.is_empty() && k.methods.iter().any(|m| m == name));
            return if redefined { Err("overridable") } else { Ok(found) };
        }
        let path = strings(&object["class"]).ok_or("object_type")?;
        // `let open M in new c`: the class may be M's
        if opened && path.len() == 1 {
            return Err("external_open");
        }
        let class = self.class_path(file, module, item, &path, 0).ok_or("external_class")?;
        self.method(class, name, 0)
    }

    /// The instance variables of the ancestors of an object (None: an ancestor is not
    /// known).
    fn ancestor_variables(&mut self, file: usize, module: usize, limit: Option<usize>, ancestors: &[Option<Vec<String>>], depth: usize) -> Option<Vec<String>> {
        if depth > 16 {
            return None;
        }
        let mut vars = Vec::new();
        for ancestor in ancestors {
            let path = ancestor.as_ref()?;
            let (f, c) = self.class_path(file, module, limit, path, depth)?;
            let (instance, inherits, cm) = {
                let class = &self.files[f].classes[c];
                (class.instance.clone()?, class.inherits.clone(), class.module)
            };
            let item = self.files[f].items.iter().position(|i| matches!(i.kind, ItemKind::Class(k) if k == c));
            vars.extend(instance);
            vars.extend(self.ancestor_variables(f, cm, item, &inherits, depth + 1)?);
        }
        Some(vars)
    }

    /// A bare name from a structure context: the module's visible items, then the
    /// enclosing modules'.
    fn scope_value(&mut self, file: usize, module: usize, limit: Option<usize>, name: &str) -> Lookup {
        let mut m = module;
        let mut limit = limit;
        loop {
            match self.own_value_walk((file, m), name, limit, true) {
                Lookup::Absent => {}
                other => return other,
            }
            match self.files[file].modules[m].parent {
                Some(p) => {
                    limit = self.files[file].modules[m].item;
                    m = p;
                }
                None => return Lookup::Absent,
            }
        }
    }
}

fn capitalized(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

/// the alias module of each wrapped library without a main module in the source (`Gramlib`,
/// members `Gramlib.Stream`), and the module of each subdirectory of a library with `include_subdirs qualified`, as
/// files without source whose modules link to the member files.
fn add_dune_aliases(files: &mut Vec<File>, units: &mut HashMap<(PathBuf, String), (Vec<usize>, Vec<usize>)>, dune: &Dune) {
    let mut members: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    for (i, f) in files.iter().enumerate() {
        if let Member::Stanza(s) = f.dune {
            members.entry(s).or_default().push(i);
        }
    }
    // a synthetic unit `name` in `dir` whose members are (module name, linked file)
    fn push(files: &mut Vec<File>, units: &mut HashMap<(PathBuf, String), (Vec<usize>, Vec<usize>)>, project: &Path, dir: &Path, name: String, entries: Vec<(String, usize)>, stanza: usize, namespace: bool) -> usize {
        let unit = Module { name: name.clone(), parent: None, kind: "unit".into(), target: None, params: Vec::new(), item: None, constrained: false, opaque: false, link: None };
        let mut modules = vec![unit];
        let mut items = Vec::new();
        for (group, (member, target)) in entries.into_iter().enumerate() {
            items.push(Item { module: 0, kind: ItemKind::Module(modules.len()), group, rec: false, line: 0, cond: Vec::new(), until: None });
            modules.push(Module { name: member, parent: Some(0), kind: "link".into(), target: None, params: Vec::new(), item: Some(items.len() - 1), constrained: false, opaque: false, link: Some(target) });
        }
        let mut module_items = vec![Vec::new(); modules.len()];
        module_items[0] = (0..items.len()).collect();
        let dir_s = dir.display().to_string();
        files.push(File {
            path: format!("{dir_s}/<dune {name}>"),
            path_dir: dir_s,
            interface: false,
            modules,
            values: Vec::new(),
            items,
            module_items,
            classes: Vec::new(),
            unit: name.clone(),
            project: project.to_path_buf(),
            dune: Member::Stanza(stanza),
            namespace,
        });
        let index = files.len() - 1;
        units.entry((project.to_path_buf(), name)).or_default().0.push(index);
        index
    }
    for (s, list) in members {
        let stanza = &dune.stanzas[s];
        let project = files[list[0]].project.clone();
        // the file of each module of a directory (an implementation, else the interface)
        let mut by_dir: std::collections::BTreeMap<PathBuf, std::collections::BTreeMap<String, usize>> = std::collections::BTreeMap::new();
        for &i in &list {
            let entry = by_dir.entry(PathBuf::from(&files[i].path_dir)).or_default().entry(files[i].unit.clone()).or_insert(i);
            if files[*entry].interface && !files[i].interface {
                *entry = i;
            }
        }
        // with `include_subdirs qualified`, every subdirectory is a module of its parent (deepest first)
        let mut dirs: std::collections::BTreeSet<PathBuf> = std::collections::BTreeSet::new();
        if stanza.qualified {
            for d in by_dir.keys() {
                let mut cur = Some(d.as_path());
                while let Some(c) = cur.filter(|c| c.starts_with(&stanza.owner) && *c != stanza.owner) {
                    dirs.insert(c.to_path_buf());
                    cur = c.parent();
                }
            }
        }
        let mut namespaces: HashMap<PathBuf, usize> = HashMap::new();
        let mut ordered: Vec<PathBuf> = dirs.into_iter().collect();
        ordered.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for d in ordered {
            let Some(name) = d.file_name().map(|n| capitalized(&n.to_string_lossy())) else { continue };
            // a module named like the directory is the directory's module (dune): no alias module
            if let Some(&main) = by_dir.get(&d).and_then(|m| m.get(&name)) {
                namespaces.insert(d, main);
                continue;
            }
            let mut entries: Vec<(String, usize)> = by_dir.get(&d).map(|m| m.iter().map(|(u, &f)| (u.clone(), f)).collect()).unwrap_or_default();
            entries.extend(namespaces.iter().filter(|(c, _)| c.parent() == Some(d.as_path())).map(|(c, &f)| (capitalized(&c.file_name().unwrap().to_string_lossy()), f)));
            entries.sort();
            let parent = d.parent().unwrap_or(&d).to_path_buf();
            let index = push(files, units, &project, &parent, name, entries, s, true);
            namespaces.insert(d, index);
        }
        if stanza.kind != Kind::Library || !stanza.wrapped {
            continue;
        }
        let Some(main) = stanza.name.as_deref().map(capitalized) else { continue };
        if list.iter().any(|&i| files[i].unit == main) {
            continue;
        }
        let mut entries: Vec<(String, usize)> = if stanza.qualified {
            let mut e: Vec<(String, usize)> = by_dir.get(&stanza.owner).map(|m| m.iter().map(|(u, &f)| (u.clone(), f)).collect()).unwrap_or_default();
            e.extend(namespaces.iter().filter(|(c, _)| c.parent() == Some(stanza.owner.as_path())).map(|(c, &f)| (capitalized(&c.file_name().unwrap().to_string_lossy()), f)));
            e
        } else {
            by_dir.values().flat_map(|m| m.iter().map(|(u, &f)| (u.clone(), f))).collect()
        };
        entries.sort();
        entries.dedup_by(|a, b| a.0 == b.0);
        push(files, units, &project, &stanza.owner, main, entries, s, false);
    }
}

pub fn resolve(graph: &mut CodeGraph) {
    let mut cache = HashMap::new();
    let mut files = Vec::new();
    let mut by_path: HashMap<String, usize> = HashMap::new();
    let file_nodes: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::CodeFile && n.properties.get_string("language") == Some("ocaml") && n.properties.get_string("ocaml_model").is_some())
        .map(|(id, _)| id)
        .collect();
    if file_nodes.is_empty() {
        return;
    }
    let mut units: HashMap<(PathBuf, String), (Vec<usize>, Vec<usize>)> = HashMap::new();
    let mut ordered: Vec<(String, String)> = file_nodes
        .iter()
        .filter_map(|id| {
            let n = graph.get_node(*id).ok()?;
            Some((n.properties.get_string("path")?.to_owned(), n.properties.get_string("ocaml_model")?.to_owned()))
        })
        .collect();
    ordered.sort();
    for (path, model) in ordered {
        let Ok(model) = serde_json::from_str::<Value>(&model) else { continue };
        let project = project_of(&path, &mut cache);
        let unit = codegraph_ocaml::unit_name(Path::new(&path));
        let file = parse_file(&path, &model, project.clone(), unit.clone());
        let index = files.len();
        let entry = units.entry((project, unit)).or_default();
        if file.interface {
            entry.1.push(index);
        } else {
            entry.0.push(index);
        }
        by_path.insert(path, index);
        files.push(file);
    }
    // the stanza of each file of a dune project, and the alias modules dune generates
    let mut dune = Dune::default();
    for f in files.iter_mut() {
        if f.project.join("dune-project").is_file() {
            f.dune = dune.member(Path::new(&f.path), &f.project);
        }
    }
    add_dune_aliases(&mut files, &mut units, &dune);
    // node ids of values and modules
    let mut value_nodes: HashMap<(usize, usize), NodeId> = HashMap::new();
    let mut method_nodes: HashMap<(usize, usize, usize), NodeId> = HashMap::new();
    let mut callers: Vec<(NodeId, usize)> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        if node.properties.get_string("language") != Some("ocaml") {
            continue;
        }
        let Some(&file) = node.properties.get_string("path").and_then(|p| by_path.get(p)) else { continue };
        if node.node_type == NodeType::Function {
            if let Some(v) = node.properties.get_int("ocaml_value") {
                value_nodes.insert((file, v as usize), id);
            }
            if let (Some(c), Some(m)) = (node.properties.get_int("ocaml_class"), node.properties.get_int("ocaml_method")) {
                method_nodes.insert((file, c as usize, m as usize), id);
            }
        }
        if node.properties.get_string("unresolved_call_sites").is_some() {
            callers.push((id, file));
        }
    }
    callers.sort();
    let mut ctx = Ctx { files, units, values: HashMap::new(), paths: HashMap::new(), in_progress: HashSet::new(), looked_for: HashSet::new(), blocker: None, stanzas: dune.stanzas.clone(), site: None };

    for (caller, file) in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("ocaml_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let scope = site["ocamlScope"].clone();
            let module = scope["module"].as_u64().unwrap_or(0) as usize;
            let item = scope["item"].as_u64().map(|i| i as usize);
            let opens: Vec<Option<Vec<String>>> = scope["opens"].as_array().map(|a| a.iter().map(strings).collect()).unwrap_or_default();
            let shadow = scope["shadow"].as_str();
            let ancestors: Vec<Option<Vec<String>>> = scope["ancestors"].as_array().map(|a| a.iter().map(strings).collect()).unwrap_or_default();
            let name = site["rawCallee"].as_str().unwrap_or("").to_owned();
            let qualifier = strings(&site["qualifier"]).unwrap_or_default();
            ctx.blocker = None;
            // the branches the site is in
            ctx.site = Some((file, item.and_then(|i| ctx.files[file].items.get(i)).map(|it| it.cond.iter().map(|&(g, b, _)| (g, b)).collect()).unwrap_or_default()));
            let object = site["ocamlObject"].clone();
            let mut invoked = None;
            let outcome: Result<((usize, usize), &'static str), &'static str> = if object.is_object() {
                ctx.invocation(file, module, item, !opens.is_empty(), &object, &name).map(|m| {
                    invoked = method_nodes.get(&m).copied();
                    ((usize::MAX, 0), "ocaml_method_v1")
                })
            } else if qualifier.is_empty() {
                bare(&mut ctx, file, module, item, &opens, shadow, &ancestors, &name)
            } else {
                let alias: Option<LocalAlias> = scope.get("alias").and_then(|a| {
                    let target = strings(&a["target"])?;
                    let outer = a["opens"].as_array().map(|v| v.iter().map(strings).collect()).unwrap_or_default();
                    Some((target, outer))
                });
                qualified(&mut ctx, file, module, item, &opens, shadow, alias.as_ref(), &qualifier, &name)
            };
            if let Some(o) = site.as_object_mut() {
                o.remove("ocamlScope");
            }
            let (target, resolver) = match outcome {
                Ok(found) => found,
                // an ancestor's instance variable: not a value site
                Err("instance_variable") => continue,
                Err(reason) => {
                    site["reason"] = reason.into();
                    if matches!(reason, "external_open" | "opaque_module" | "ambiguous" | "conditional") {
                        if let Some(blocker) = ctx.blocker.take() {
                            site["blockedBy"] = blocker;
                        }
                    }
                    remaining.push(site);
                    continue;
                }
            };
            let Some(callee) = invoked.or_else(|| value_nodes.get(&target).copied()) else {
                site["reason"] = "no_definition".into();
                remaining.push(site);
                continue;
            };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", resolver)
                .with("resolved_by", resolver.trim_end_matches("_v1"))
                .with("is_direct", "true")
                .with("call_site_callee", name)
                .with("call_site_kind", site["kind"].as_str().unwrap_or("").to_owned())
                .with("call_site_arity", site["arity"].as_i64().unwrap_or(0))
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            if !qualifier.is_empty() {
                props = props.with("call_site_qualifier", qualifier.join("."));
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

type Outcome = Result<((usize, usize), &'static str), &'static str>;

/// A bare value name.
#[allow(clippy::too_many_arguments)]
fn bare(ctx: &mut Ctx, file: usize, module: usize, item: Option<usize>, opens: &[Option<Vec<String>>], shadow: Option<&str>, ancestors: &[Option<Vec<String>>], name: &str) -> Outcome {
    for (k, open) in opens.iter().enumerate() {
        let Some(path) = open else {
            ctx.blocker.get_or_insert_with(|| serde_json::json!({"expressionOpen": Value::Null}));
            return Err("external_open");
        };
        let Ok(r) = open_module(ctx, file, module, item, &opens[k + 1..], path) else {
            ctx.blocker = Some(serde_json::json!({"expressionOpen": path}));
            return Err("external_open");
        };
        match ctx.supplied(r, name, file) {
            Lookup::Found(f, v) => return Ok(((f, v), "ocaml_open_v1")),
            Lookup::Stop(reason) => {
                // the opened module's contents are not provable: the open is the evidence
                ctx.blocker.get_or_insert_with(|| serde_json::json!({"expressionOpen": path}));
                return Err(reason);
            }
            Lookup::Absent => {}
        }
    }
    match shadow {
        Some("local") => return Err("local_variable"),
        // no open defines it: the object's instance variable (not a site)
        Some("instance_variable") => return Err("instance_variable"),
        // a method of an object that inherits: an instance variable of an ancestor is not
        // a value (A-OCAML-4)
        Some("instance") => match ctx.ancestor_variables(file, module, item, ancestors, 0) {
            None => return Err("inherited_instance"),
            Some(vars) if vars.iter().any(|v| v == name) => return Err("instance_variable"),
            Some(_) => {}
        },
        _ => {}
    }
    match ctx.scope_value(file, module, item, name) {
        // a value of the site's module or of a module containing it; else an open/include
        Lookup::Found(f, v) => {
            let owner = ctx.files[f].values[v].module;
            let mut m = Some(module);
            let mut own = false;
            while let Some(i) = m.filter(|_| f == file) {
                own |= i == owner;
                m = ctx.files[file].modules[i].parent;
            }
            Ok(((f, v), if own { "ocaml_module_v1" } else { "ocaml_open_v1" }))
        }
        Lookup::Stop(reason) => Err(reason),
        Lookup::Absent => match ctx.stdlib(file) {
            Some(stdlib) => match ctx.value(stdlib, name, file) {
                Lookup::Found(f, v) => Ok(((f, v), "ocaml_stdlib_v1")),
                Lookup::Stop(reason) => Err(reason),
                Lookup::Absent => Err("external"),
            },
            None => Err("external"),
        },
    }
}

/// A module path opened by an expression-level open, seen through the opens outside it.
fn open_module(ctx: &mut Ctx, file: usize, module: usize, item: Option<usize>, outer: &[Option<Vec<String>>], path: &[String]) -> Result<ModRef, &'static str> {
    let first = module_in_scope(ctx, file, module, item, outer, None, None, &path[0])?;
    let mut current = first;
    for component in &path[1..] {
        current = ctx.submodule(current, component, file)?;
    }
    Ok(current)
}

/// A module name seen from a site: its expression-level opens, a local module, then the
/// structure.
/// A local module alias (`let module M = A.B in`): its target and the opens outside it.
type LocalAlias = (Vec<String>, Vec<Option<Vec<String>>>);

#[allow(clippy::too_many_arguments)]
fn module_in_scope(ctx: &mut Ctx, file: usize, module: usize, item: Option<usize>, opens: &[Option<Vec<String>>], shadow: Option<&str>, alias: Option<&LocalAlias>, name: &str) -> Result<ModRef, &'static str> {
    // the first expression-level open skipped without proof that it does not define the name
    let mut unproven: Option<Value> = None;
    for (k, open) in opens.iter().enumerate() {
        let Some(path) = open else {
            // A-OCAML-2
            unproven.get_or_insert_with(|| serde_json::json!({"expressionOpen": Value::Null}));
            continue;
        };
        let saved = ctx.blocker.take();
        match open_module(ctx, file, module, item, &opens[k + 1..], path) {
            Ok(r) => match ctx.submodule(r, name, file) {
                Ok(found) => return Ok(found),
                Err("not_found") => {}
                Err(_) => {
                    let evidence = ctx.blocker.take().unwrap_or_else(|| serde_json::json!({"expressionOpen": path}));
                    unproven.get_or_insert(evidence);
                }
            },
            Err(_) => {
                unproven.get_or_insert_with(|| serde_json::json!({"expressionOpen": path}));
            }
        }
        ctx.blocker = saved;
    }
    match (shadow, alias) {
        (Some("local_module"), _) => return Err("local_module"),
        (Some("local_alias"), Some((target, outer))) => return open_module(ctx, file, module, item, outer, target),
        _ => {}
    }
    match ctx.module_name(file, module, item, name) {
        Err("external") if unproven.is_some() => {
            if ctx.blocker.is_none() {
                ctx.blocker = unproven;
            }
            Err("external_open")
        }
        other => other,
    }
}

/// A qualified value `M.N.x`.
#[allow(clippy::too_many_arguments)]
fn qualified(ctx: &mut Ctx, file: usize, module: usize, item: Option<usize>, opens: &[Option<Vec<String>>], shadow: Option<&str>, alias: Option<&LocalAlias>, qualifier: &[String], name: &str) -> Outcome {
    let mut current = module_in_scope(ctx, file, module, item, opens, shadow, alias, &qualifier[0])?;
    for component in &qualifier[1..] {
        current = ctx.submodule(current, component, file).map_err(|e| if e == "not_found" { "external" } else { e })?;
    }
    match ctx.value(current, name, file) {
        Lookup::Found(f, v) => Ok(((f, v), "ocaml_path_v1")),
        Lookup::Stop(reason) => Err(reason),
        Lookup::Absent => Err("not_found"),
    }
}

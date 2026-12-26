// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Verilog sites resolved
//! as IEEE 1800-2017 §23.8 and §26.3 look names up. A function or task call resolves in the
//! scope around it (the functions and tasks of its design unit, also those of the files
//! included in that unit; then the names the unit imports explicitly, then by wildcard), then
//! in the file's compilation-unit scope `$unit` the same way; one definition is the target.
//! An included file the repository does not have may declare the name, and a DPI import
//! declares a foreign one, so the lookup stops there. `p::f` resolves in package p. Calls in
//! classes (virtual dispatch) and hierarchical names stay open. A-VLOG-1: a module
//! (interface, program, primitive) or package name defined once in the repository is the one
//! an instance or an import names.
//!
//! a class header clause names the one class or interface class of the repository with that
//! name (as A-VLOG-1): `Extends` (class→class, interface class→interface class) and
//! `Implements` (class→interface class); external, ambiguous or wrong-kind names give no edge.
//! a type name use is a `References` edge to the one typedef its scope
//! sees, looked up as calls are: the function, the unit (its includes, its explicit then
//! wildcard package imports) and the units around it, then `$unit`; `p::T` in package p. A
//! class with a base stops the lookup (inherited names are unknown), a name of a class, module
//! or interface is never a typedef use.
//!
//! group V2: a file
//! that every `` `include `` able to name it includes in the body of one class is a fragment of that class: its
//! `$unit` methods are members of the class (never `$unit` targets), its calls are calls in the class; in two classes
//! it is not attributed (`multi_class_fragment`). an unqualified call in a class
//! method resolves, with the method as caller, to a function of the scopes around the class when every class of the
//! `extends` chain (and every implemented interface class) is known and none declares the name, or to a member that is
//! provably not virtual (IEEE 1800-2017 §8.20); otherwise `class_method` with the detail (`classLookup`). Recomputed
//! from scratch on every pass. a base the repository does not have, named `U` or
//! `uvm_pkg::U`, is the UVM class U of the versioned catalog (`codegraph_verilog::uvm_catalog`): a known class whose
//! closure declares the names of the official libraries (`uvm_member` when it declares the name).
use codegraph::{CodeGraph, EdgeType, Node, NodeId, NodeType, PropertyMap};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

#[derive(Deserialize)]
struct Unit {
    kind: String,
    name: String,
}

#[derive(Deserialize)]
struct Func {
    unit: Option<usize>,
    name: String,
    /// a method of a class-body fragment file: never a target.
    #[serde(default)]
    class_item: bool,
    /// declared `virtual`.
    #[serde(default, rename = "virtual")]
    is_virtual: bool,
    /// the generate block it is declared in (line and column of `begin` and of `end`): its name is
    /// visible in the block only (§27.6)
    #[serde(default)]
    region: Option<Region>,
}

type Region = (usize, usize, usize, usize);

fn within(region: &Region, line: usize, column: usize) -> bool {
    let (a, b, c, d) = *region;
    (a, b) <= (line, column) && (line, column) <= (c, d)
}

/// Among the declarations of the generate blocks around a place, those of the innermost.
fn innermost<T: Copy>(found: impl Iterator<Item = (Region, T)>) -> Vec<T> {
    let all: Vec<(Region, T)> = found.collect();
    let Some(start) = all.iter().map(|((a, b, _, _), _)| (*a, *b)).max() else { return Vec::new() };
    all.into_iter().filter(|((a, b, _, _), _)| (*a, *b) == start).map(|(_, x)| x).collect()
}

/// a bodyless method (`extern`/`pure virtual`) of a class or of a class-body fragment.
#[derive(Deserialize)]
struct Proto {
    unit: Option<usize>,
    name: String,
    #[serde(default, rename = "virtual")]
    is_virtual: bool,
}

/// a macro of unknown text that may declare members (`header`: bases) of a class.
#[derive(Deserialize)]
struct ClassMacro {
    unit: Option<usize>,
    #[serde(default)]
    header: bool,
}

#[derive(Deserialize)]
struct Include {
    name: String,
    unit: Option<usize>,
}

#[derive(Deserialize)]
struct Import {
    unit: Option<usize>,
    package: Option<String>,
    name: Option<String>,
    /// a block-level import: its block's names, never the unit's.
    #[serde(default)]
    block: bool,
    #[serde(default)]
    func: Option<usize>,
    /// a block import's `import` keyword and the token closing its block.
    #[serde(default)]
    line: Option<usize>,
    #[serde(default)]
    column: Option<usize>,
    #[serde(default, rename = "endLine")]
    end_line: Option<usize>,
    #[serde(default, rename = "endColumn")]
    end_column: Option<usize>,
}

/// the block imports applicable to a use at `(line, column)` of unit `unit` and function
/// `func` (same unit and function, before the use, the use not after the end of the block); Err when a block import
/// before the use has no position or no end (the scope is not proven).
fn block_imports(m: &Model, unit: Option<usize>, func: Option<usize>, line: usize, column: usize) -> Result<Vec<&Import>, ()> {
    let at = (line, column);
    let mut out = Vec::new();
    for i in m.imports.iter().filter(|i| i.block && i.unit == unit && (i.func == func || i.func.is_none()) && i.package.is_some()) {
        let Some(start) = i.line.zip(i.column) else { return Err(()) };
        if start >= at {
            continue;
        }
        match i.end_line.zip(i.end_column) {
            Some(end) if at <= end => out.push(i),
            Some(_) => {}
            None => return Err(()),
        }
    }
    Ok(out)
}

/// the answer of the block scope for `name` from the applicable block imports, with
/// `members(p, name)` the declarations `name` of package `p` (None: `p` is not one package of the repository):
/// Some(Ok) one declaration, Some(Err(reason)) the block names it without one target, None the block does not name it.
fn block_lookup<T: Copy + PartialEq>(imports: &[&Import], name: &str, members: impl Fn(&str, &str) -> Option<Vec<T>>) -> Option<Result<T, &'static str>> {
    if let Some(i) = imports.iter().find(|i| i.name.as_deref() == Some(name)) {
        return Some(match members(i.package.as_deref().unwrap(), name).as_deref() {
            Some([one]) => Ok(*one),
            Some([_, _, ..]) => Err("ambiguous"),
            Some([]) => Err("external"),
            None => Err("package_import"),
        });
    }
    let mut found: Vec<T> = Vec::new();
    for i in imports.iter().filter(|i| i.name.is_none()) {
        match members(i.package.as_deref().unwrap(), name) {
            Some(ids) => {
                for id in ids {
                    if !found.contains(&id) {
                        found.push(id);
                    }
                }
            }
            None => return Some(Err("package_import")),
        }
    }
    match found.as_slice() {
        [one] => Some(Ok(*one)),
        [_, _, ..] => Some(Err("ambiguous")),
        [] => None,
    }
}

#[derive(Deserialize)]
struct Model {
    units: Vec<Unit>,
    funcs: Vec<Func>,
    includes: Vec<Include>,
    #[serde(default)]
    imports: Vec<Import>,
    #[serde(default)]
    protos: Vec<Proto>,
    #[serde(default)]
    macros: Vec<ClassMacro>,
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out
}

/// Names a scope declares, and whether an include of the scope is missing.
struct Scope {
    funcs: HashMap<String, Vec<NodeId>>,
    unknown_include: bool,
}

pub fn resolve(graph: &mut CodeGraph) {
    resolve_sites(graph);
    resolve_class_calls(graph);
    resolve_supertypes(graph);
    resolve_type_refs(graph);
}

/// the context of a class-body fragment file.
#[derive(Clone, PartialEq, Eq, Debug)]
enum FragCtx {
    /// included only in the body of this class (file, unit)
    Class(String, usize),
    /// included only in class bodies, of two or more classes
    Multi,
}

/// the files an `` `include "name" `` of `from` can name (relative to the includer's
/// directory, or by a path suffix: an include directory) and the one it names (None: not unique).
fn include_targets(models: &HashMap<String, Model>, by_base: &HashMap<String, Vec<String>>, from: &str, name: &str) -> (Vec<String>, Option<String>) {
    let dir = Path::new(from).parent().unwrap_or(Path::new(""));
    let rel = normalize(&dir.join(name)).to_string_lossy().into_owned();
    let mut can = Vec::new();
    let mut names = None;
    if models.contains_key(&rel) {
        can.push(rel.clone());
        names = Some(rel.clone());
    }
    let clean = name.trim_start_matches("./");
    if !clean.is_empty() && !clean.split('/').any(|c| c == ".." || c == ".") && !clean.starts_with('/') {
        let base = clean.rsplit('/').next().unwrap_or(clean);
        let suffix = format!("/{clean}");
        let found: Vec<&String> = by_base.get(base).map(|v| v.iter().filter(|f| **f != rel && f.ends_with(&suffix)).collect()).unwrap_or_default();
        if names.is_none() && found.len() == 1 {
            names = Some(found[0].clone());
        }
        can.extend(found.into_iter().cloned());
    }
    (can, names)
}

fn files_by_base(models: &HashMap<String, Model>) -> HashMap<String, Vec<String>> {
    let mut by_base: HashMap<String, Vec<String>> = HashMap::new();
    for path in models.keys() {
        if let Some(base) = Path::new(path).file_name() {
            by_base.entry(base.to_string_lossy().into_owned()).or_default().push(path.clone());
        }
    }
    by_base
}

/// the class-body fragments of the repository: every include that can name the file is
/// in a class body, at least one names it.
fn fragments(models: &HashMap<String, Model>) -> HashMap<String, FragCtx> {
    let by_base = files_by_base(models);
    // file -> (class of the include, whether it names the file uniquely)
    let mut entries: HashMap<String, Vec<(Option<(String, usize)>, bool)>> = HashMap::new();
    for (path, m) in models {
        for inc in &m.includes {
            let (can, names) = include_targets(models, &by_base, path, &inc.name);
            let class = inc.unit.filter(|&u| m.units.get(u).is_some_and(|x| x.kind == "class")).map(|u| (path.clone(), u));
            for f in can {
                let named = names.as_deref() == Some(f.as_str());
                entries.entry(f).or_default().push((class.clone(), named));
            }
        }
    }
    let mut out = HashMap::new();
    for (file, list) in entries {
        if !list.iter().any(|(_, named)| *named) || list.iter().any(|(class, _)| class.is_none()) {
            continue;
        }
        let mut classes: Vec<&(String, usize)> = list.iter().filter_map(|(c, _)| c.as_ref()).collect();
        classes.sort();
        classes.dedup();
        match classes.as_slice() {
            [(p, u)] => out.insert(file, FragCtx::Class(p.clone(), *u)),
            _ => out.insert(file, FragCtx::Multi),
        };
    }
    out
}

/// The function lookup (scopes, includes, package imports, `$unit`), shared by the
/// site resolver and the class-call resolver.
struct Scopes<'a> {
    models: &'a HashMap<String, Model>,
    func_ids: &'a HashMap<(String, usize), NodeId>,
    packages: HashMap<String, Vec<(String, usize)>>,
    frags: &'a HashMap<String, FragCtx>,
}

impl Scopes<'_> {
    fn new<'a>(models: &'a HashMap<String, Model>, func_ids: &'a HashMap<(String, usize), NodeId>, frags: &'a HashMap<String, FragCtx>) -> Scopes<'a> {
        let mut packages: HashMap<String, Vec<(String, usize)>> = HashMap::new();
        for (path, m) in models {
            for (i, u) in m.units.iter().enumerate() {
                if u.kind == "package" {
                    packages.entry(u.name.clone()).or_default().push((path.clone(), i));
                }
            }
        }
        Scopes { models, func_ids, packages, frags }
    }

    /// The scope of a unit (Some) or of the file's `$unit` (None). the `$unit`
    /// functions of a class-body fragment are class members, never in a scope.
    fn scope(&self, path: &str, unit: Option<usize>) -> Scope {
        let mut s = Scope { funcs: HashMap::new(), unknown_include: false };
        let Some(m) = self.models.get(path) else { return s };
        let own_fragment = self.frags.contains_key(path);
        for (i, f) in m.funcs.iter().enumerate() {
            if f.unit == unit && f.region.is_none() && !f.class_item && !(f.unit.is_none() && own_fragment) {
                if let Some(&id) = self.func_ids.get(&(path.to_owned(), i)) {
                    s.funcs.entry(f.name.clone()).or_default().push(id);
                }
            }
        }
        let dir = Path::new(path).parent().unwrap_or(Path::new(""));
        for inc in m.includes.iter().filter(|i| i.unit == unit) {
            let target = normalize(&dir.join(&inc.name)).to_string_lossy().into_owned();
            match self.models.get(&target) {
                Some(im) => {
                    let fragment = self.frags.contains_key(&target);
                    for (i, f) in im.funcs.iter().enumerate() {
                        if f.unit.is_none() && f.region.is_none() && !f.class_item && !fragment {
                            if let Some(&id) = self.func_ids.get(&(target.clone(), i)) {
                                s.funcs.entry(f.name.clone()).or_default().push(id);
                            }
                        }
                    }
                }
                None => s.unknown_include = true,
            }
        }
        s
    }

    /// A package's function `name` (None: not a single package of the repository).
    fn package_funcs(&self, p: &str, name: &str) -> Option<Vec<NodeId>> {
        match self.packages.get(p).map(Vec::as_slice) {
            Some([(ppath, pi)]) => Some(self.scope(ppath, Some(*pi)).funcs.get(name).cloned().unwrap_or_default()),
            _ => None,
        }
    }

    /// One scope's answer for `name`, None when the scope does not declare it.
    fn lookup(&self, path: &str, unit: Option<usize>, name: &str) -> Option<Result<NodeId, &'static str>> {
        let sc = self.scope(path, unit);
        match sc.funcs.get(name).map(Vec::as_slice) {
            Some([id]) => return Some(Ok(*id)),
            Some([_, _, ..]) => return Some(Err("ambiguous")),
            _ => {}
        }
        if sc.unknown_include {
            return Some(Err("unresolved_include"));
        }
        let imports: Vec<&Import> = self.models.get(path).map(|m| m.imports.iter().filter(|i| i.unit == unit && !i.block).collect()).unwrap_or_default();
        if imports.iter().any(|i| i.package.is_none() && i.name.as_deref() == Some(name)) {
            // a DPI import: a foreign function
            return Some(Err("external"));
        }
        if let Some(i) = imports.iter().find(|i| i.package.is_some() && i.name.as_deref() == Some(name)) {
            return Some(match self.package_funcs(i.package.as_deref().unwrap(), name).as_deref() {
                Some([id]) => Ok(*id),
                Some([_, _, ..]) => Err("ambiguous"),
                Some([]) => Err("external"),
                None => Err("package_import"),
            });
        }
        let mut found: Vec<NodeId> = Vec::new();
        for i in imports.iter().filter(|i| i.package.is_some() && i.name.is_none()) {
            match self.package_funcs(i.package.as_deref().unwrap(), name) {
                Some(ids) => found.extend(ids),
                None => return Some(Err("package_import")),
            }
        }
        match found.as_slice() {
            [id] => Some(Ok(*id)),
            [_, _, ..] => Some(Err("ambiguous")),
            [] => None,
        }
    }
}

fn is_verilog(node: &Node) -> bool {
    matches!(node.properties.get_string("language"), Some("verilog" | "systemverilog"))
}

fn has_edge(graph: &CodeGraph, from: NodeId, to: NodeId, edge: EdgeType) -> bool {
    graph.get_edges_between(from, to).unwrap_or_default().iter().any(|id| graph.get_edge(*id).is_ok_and(|e| e.edge_type == edge))
}

/// `Extends`/`Implements` edges of class header clauses.
fn resolve_supertypes(graph: &mut CodeGraph) {
    let mut classes: HashMap<String, Vec<(NodeId, String)>> = HashMap::new();
    let mut clauses: Vec<(NodeId, String, Vec<Value>)> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        if node.node_type != NodeType::Class || !is_verilog(node) {
            continue;
        }
        let Some(kind) = node.properties.get_string("verilog_kind") else { continue };
        if !matches!(kind, "class" | "interface_class") {
            continue;
        }
        if let Some(name) = node.properties.get_string("name") {
            classes.entry(name.to_owned()).or_default().push((id, kind.to_owned()));
        }
        if let Some(raw) = node.properties.get_string("verilog_supertypes") {
            clauses.push((id, kind.to_owned(), serde_json::from_str(raw).unwrap_or_default()));
        }
    }
    clauses.sort_by_key(|(id, _, _)| *id);
    for (class, kind, list) in clauses {
        for clause in list {
            let relation = clause["relation"].as_str().unwrap_or("");
            let wanted = match (kind.as_str(), relation) {
                ("class", "extends") => "class",
                ("class", "implements") | ("interface_class", "extends") => "interface_class",
                _ => continue,
            };
            // one class of the repository with the name (A-VLOG-1), of the kind the clause names
            let Some([(target, target_kind)]) = clause["name"].as_str().and_then(|n| classes.get(n)).map(Vec::as_slice) else { continue };
            if target_kind != wanted || *target == class {
                continue;
            }
            let edge = if relation == "implements" { EdgeType::Implements } else { EdgeType::Extends };
            if has_edge(graph, class, *target, edge) {
                continue;
            }
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", "verilog_class_v1")
                .with("resolved_by", "verilog_class_name")
                .with("verilog_relation", relation.to_owned());
            for (source, destination) in [("line", "ref_line"), ("column", "ref_column")] {
                if let Some(value) = clause[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            let _ = graph.add_edge(class, *target, edge, props);
        }
    }
}

/// `References` edges from type name uses to the typedef they name.
fn resolve_type_refs(graph: &mut CodeGraph) {
    #[derive(Default)]
    struct UnitInfo {
        kind: String,
        parent: Option<usize>,
        based: bool,
    }
    let mut models: HashMap<String, Model> = HashMap::new();
    let mut units: HashMap<(String, usize), UnitInfo> = HashMap::new();
    // (path, unit, func, name) -> typedef nodes
    let mut typedefs: HashMap<(String, Option<usize>, Option<usize>, String), Vec<NodeId>> = HashMap::new();
    let mut generated: HashMap<(String, Option<usize>, String), Vec<(Region, NodeId)>> = HashMap::new();
    // function-local typedefs by (path, func, name)
    let mut local: HashMap<(String, usize, String), Vec<NodeId>> = HashMap::new();
    let mut other_types: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut referrers: Vec<(NodeId, String, Vec<Value>)> = Vec::new();
    // nodes holding sites of a previous pass (rewritten, `[]` when none is left)
    let mut stale: Vec<NodeId> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        if !is_verilog(node) {
            continue;
        }
        let p = &node.properties;
        let path = p.get_string("path").unwrap_or("").to_owned();
        if p.get_string(REFERENCE_SITES).is_some() {
            stale.push(id);
        }
        match node.node_type {
            NodeType::CodeFile => {
                if let Some(m) = p.get_string("verilog_model").and_then(|s| serde_json::from_str::<Model>(s).ok()) {
                    models.insert(path.clone(), m);
                }
            }
            NodeType::Class => {
                if let (Some(i), Some(kind)) = (p.get_int("verilog_unit"), p.get_string("verilog_kind")) {
                    let based = p
                        .get_string("verilog_supertypes")
                        .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())
                        .is_some_and(|l| l.iter().any(|c| c["relation"].as_str() == Some("extends")));
                    let parent = p.get_int("verilog_parent_unit").map(|u| u as usize);
                    units.insert((path.clone(), i as usize), UnitInfo { kind: kind.to_owned(), parent, based });
                    if kind != "package" {
                        if let Some(name) = p.get_string("name") {
                            other_types.insert(name.to_owned());
                        }
                    }
                }
            }
            NodeType::Type if p.get_string("verilog_decl") == Some("typedef") => {
                let unit = p.get_int("verilog_typedef_unit").map(|u| u as usize);
                let func = p.get_int("verilog_typedef_func").map(|f| f as usize);
                let region = p.get_string("verilog_typedef_region").and_then(|r| serde_json::from_str::<Region>(r).ok());
                if let (Some(region), Some(name)) = (region, p.get_string("name")) {
                    generated.entry((path.clone(), unit, name.to_owned())).or_default().push((region, id));
                } else if let Some(name) = p.get_string("name") {
                    typedefs.entry((path.clone(), unit, func, name.to_owned())).or_default().push(id);
                    if let Some(f) = func {
                        local.entry((path.clone(), f, name.to_owned())).or_default().push(id);
                    }
                }
            }
            _ => {}
        }
        if let Some(raw) = p.get_string("verilog_type_refs") {
            referrers.push((id, path, serde_json::from_str(raw).unwrap_or_default()));
        }
    }
    if referrers.is_empty() || typedefs.is_empty() && generated.is_empty() {
        write_reference_sites(graph, &stale, HashMap::new());
        return;
    }
    let mut packages: HashMap<String, Vec<(String, usize)>> = HashMap::new();
    for ((path, i), u) in &units {
        if u.kind == "package" {
            if let Some(name) = models.get(path).and_then(|m| m.units.get(*i)) {
                packages.entry(name.name.clone()).or_default().push((path.clone(), *i));
            }
        }
    }
    // the typedefs `name` a scope declares (with the `$unit` of the files it includes), and
    // whether one of its includes is missing
    let declared = |path: &str, unit: Option<usize>, func: Option<usize>, name: &str| -> (Vec<NodeId>, bool) {
        let mut found = typedefs.get(&(path.to_owned(), unit, func, name.to_owned())).cloned().unwrap_or_default();
        let mut unknown = false;
        if func.is_none() {
            if let Some(m) = models.get(path) {
                let dir = Path::new(path).parent().unwrap_or(Path::new(""));
                for inc in m.includes.iter().filter(|i| i.unit == unit) {
                    let target = normalize(&dir.join(&inc.name)).to_string_lossy().into_owned();
                    if models.contains_key(&target) {
                        found.extend(typedefs.get(&(target, None, None, name.to_owned())).cloned().unwrap_or_default());
                    } else {
                        unknown = true;
                    }
                }
            }
        }
        (found, unknown)
    };
    // package p's typedef `name` (None: p is not one package of the repository)
    let package_typedefs = |p: &str, name: &str| -> Option<Vec<NodeId>> {
        match packages.get(p).map(Vec::as_slice) {
            Some([(path, i)]) => Some(declared(path, Some(*i), None, name).0),
            _ => None,
        }
    };
    let one = |ids: &[NodeId]| -> Option<Result<NodeId, ()>> {
        match ids {
            [id] => Some(Ok(*id)),
            [] => None,
            _ => Some(Err(())),
        }
    };
    // one scope's answer: Some(Ok) the typedef, Some(Err) the lookup stops without one
    let lookup_scope = |path: &str, unit: Option<usize>, name: &str| -> Option<Result<NodeId, ()>> {
        let (ids, unknown) = declared(path, unit, None, name);
        if let Some(r) = one(&ids) {
            return Some(r);
        }
        if unknown {
            return Some(Err(()));
        }
        if unit.is_some_and(|u| units.get(&(path.to_owned(), u)).is_some_and(|i| i.based)) {
            return Some(Err(()));
        }
        let imports: Vec<&Import> = models.get(path).map(|m| m.imports.iter().filter(|i| i.unit == unit && i.package.is_some() && !i.block).collect()).unwrap_or_default();
        if let Some(i) = imports.iter().find(|i| i.name.as_deref() == Some(name)) {
            return Some(match package_typedefs(i.package.as_deref().unwrap(), name) {
                Some(ids) => one(&ids).unwrap_or(Err(())),
                None => Err(()),
            });
        }
        let mut found = Vec::new();
        for i in imports.iter().filter(|i| i.name.is_none()) {
            match package_typedefs(i.package.as_deref().unwrap(), name) {
                Some(ids) => found.extend(ids),
                None => return Some(Err(())),
            }
        }
        one(&found)
    };
    // the names of the repository's typedefs (a use of another name is no candidate)
    let typedef_names: std::collections::HashSet<&str> = typedefs.keys().map(|(_, _, _, n)| n.as_str()).chain(generated.keys().map(|(_, _, n)| n.as_str())).collect();
    let mut edges: Vec<(NodeId, NodeId, &'static str, i64, i64)> = Vec::new();
    let mut seen: std::collections::HashSet<(NodeId, NodeId)> = std::collections::HashSet::new();
    let mut ref_sites: HashMap<NodeId, Vec<Value>> = HashMap::new();
    referrers.sort_by_key(|(id, _, _)| *id);
    for (from, path, refs) in &referrers {
        for r in refs {
            let Some(name) = r["name"].as_str() else { continue };
            let line = r["line"].as_i64().unwrap_or(0);
            let column = r["column"].as_i64().unwrap_or(0);
            // Some(Ok) the typedef, Some(Err) the lookup stops without one, None no scope of the model declares it
            let found = match r["scope"].as_str() {
                // `p::T` with p not one package of the repository, or without one `T`: not proven
                Some(p) => Some(package_typedefs(p, name).and_then(|ids| one(&ids)).unwrap_or(Err(())).map(|id| (id, "verilog_package"))),
                // a class of the repository: a reference to the class, never a typedef site
                None if other_types.contains(name) => continue,
                None => {
                    let unit = r["unit"].as_u64().map(|u| u as usize);
                    let func = r["func"].as_u64().map(|f| f as usize);
                    // a class-body fragment's method (its class may have a base): the lookup
                    // stops without a typedef
                    let model = models.get(path);
                    if func.is_some_and(|f| model.and_then(|m| m.funcs.get(f)).is_some_and(|f| f.class_item)) {
                        Some(Err(()))
                    } else {
                        let mut result = None;
                        if let Some(f) = func {
                            result = one(&local.get(&(path.clone(), f, name.to_owned())).cloned().unwrap_or_default()).map(|r| r.map(|id| (id, "verilog_scope")));
                        }
                        // those of the generate blocks around the use hide the ones of the module
                        if result.is_none() {
                            let (line, column) = (line.max(0) as usize, column.max(0) as usize);
                            let near = generated.get(&(path.clone(), unit, name.to_owned())).into_iter().flatten().filter(|(r, _)| within(r, line, column)).copied();
                            result = one(&innermost(near)).map(|r| r.map(|id| (id, "verilog_scope")));
                        }
                        // the block imports around the use are the innermost scope
                        if result.is_none() {
                            let line = line.max(0) as usize;
                            let column = column.max(0) as usize;
                            match model.map(|m| block_imports(m, unit, func, line, column)) {
                                Some(Err(())) => result = Some(Err(())),
                                Some(Ok(imports)) if !imports.is_empty() => {
                                    result = block_lookup(&imports, name, |p, n| package_typedefs(p, n)).map(|r| r.map(|id| (id, "verilog_block_import")).map_err(|_| ()));
                                }
                                _ => {}
                            }
                        }
                        let mut scope = unit;
                        while result.is_none() {
                            result = lookup_scope(path, scope, name).map(|r| r.map(|id| (id, "verilog_scope")));
                            match scope {
                                Some(u) => scope = units.get(&(path.clone(), u)).and_then(|i| i.parent),
                                None => break,
                            }
                        }
                        result
                    }
                }
            };
            let reason = match found {
                Some(Ok((target, by))) => {
                    if seen.insert((*from, target)) {
                        edges.push((*from, target, by, line, column));
                    }
                    continue;
                }
                Some(Err(())) => "typedef_lookup_unproven",
                None => "typedef_not_in_scope",
            };
            if typedef_names.contains(name) {
                let mut site = serde_json::json!({"name": name, "line": line, "column": column, "kind": "type", "reason": reason});
                if let Some(p) = r["scope"].as_str() {
                    site["scope"] = p.into();
                }
                let list = ref_sites.entry(*from).or_default();
                if !list.contains(&site) {
                    list.push(site);
                }
            }
        }
    }
    write_reference_sites(graph, &stale, ref_sites);
    for (from, to, by, line, column) in edges {
        if has_edge(graph, from, to, EdgeType::References) {
            continue;
        }
        let props = PropertyMap::new()
            .with("resolver_evidence_version", 1i64)
            .with("resolution_status", "resolved_static")
            .with("resolver", "verilog_typedef_v1")
            .with("resolved_by", by)
            .with("ref_line", line)
            .with("ref_column", column);
        let _ = graph.add_edge(from, to, EdgeType::References, props);
    }
}

/// the property holding the type uses whose typedef is not proven.
const REFERENCE_SITES: &str = "unresolved_reference_sites";

/// write this pass's reference sites; a node of a previous pass without sites gets `[]`.
fn write_reference_sites(graph: &mut CodeGraph, stale: &[NodeId], mut sites: HashMap<NodeId, Vec<Value>>) {
    for id in stale {
        sites.entry(*id).or_default();
    }
    let mut ids: Vec<NodeId> = sites.keys().copied().collect();
    ids.sort();
    for id in ids {
        let Ok(node) = graph.get_node(id) else { continue };
        let props = node.properties.clone().with(REFERENCE_SITES, serde_json::to_string(&sites[&id]).unwrap());
        let _ = graph.update_node_properties(id, props);
    }
}

fn resolve_sites(graph: &mut CodeGraph) {
    let mut models: HashMap<String, Model> = HashMap::new();
    let mut unit_ids: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut func_ids: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut callers: Vec<NodeId> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        if !matches!(node.properties.get_string("language"), Some("verilog" | "systemverilog")) {
            continue;
        }
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        match node.node_type {
            NodeType::CodeFile => {
                if let Some(m) = node.properties.get_string("verilog_model").and_then(|s| serde_json::from_str::<Model>(s).ok()) {
                    models.insert(path.clone(), m);
                }
            }
            NodeType::Class => {
                if let Some(i) = node.properties.get_int("verilog_unit") {
                    unit_ids.insert((path.clone(), i as usize), id);
                }
            }
            NodeType::Function => {
                if let Some(i) = node.properties.get_int("verilog_func") {
                    func_ids.insert((path.clone(), i as usize), id);
                }
            }
            _ => {}
        }
        if node.properties.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if callers.is_empty() || models.is_empty() {
        return;
    }
    // module definitions by name (A-VLOG-1)
    let mut modules: HashMap<String, Vec<NodeId>> = HashMap::new();
    let mut module_units: HashMap<String, Vec<(String, usize)>> = HashMap::new();
    for (path, m) in &models {
        for (i, u) in m.units.iter().enumerate() {
            if matches!(u.kind.as_str(), "module" | "interface" | "program" | "primitive") {
                if let Some(&id) = unit_ids.get(&(path.clone(), i)) {
                    modules.entry(u.name.clone()).or_default().push(id);
                    module_units.entry(u.name.clone()).or_default().push((path.clone(), i));
                }
            }
        }
    }
    let mut classes: std::collections::HashSet<String> = std::collections::HashSet::new();
    for m in models.values() {
        for u in &m.units {
            if matches!(u.kind.as_str(), "class" | "interface_class") {
                classes.insert(u.name.clone());
            }
        }
    }
    let frags = fragments(&models);
    let scopes = Scopes::new(&models, &func_ids, &frags);
    let packages = &scopes.packages;

    callers.sort();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        // a method of a class (also defined out of the class body, `function C::m`), or a
        // site of a class-body fragment: a call in a class
        let model = models.get(&path);
        let caller_in_class = node
            .properties
            .get_int("verilog_func")
            .and_then(|i| model?.funcs.get(i as usize)?.unit)
            .and_then(|u| model?.units.get(u))
            .is_some_and(|u| matches!(u.kind.as_str(), "class" | "interface_class"));
        let fragment = frags.contains_key(&path);
        let func = node.properties.get_int("verilog_func").map(|i| i as usize);
        // Some when the block imports around the call name it (or the scope is not proven)
        let block_call = |site: &Value, name: &str| -> Option<Result<NodeId, &'static str>> {
            let m = model?;
            let unit = site["unit"].as_u64().map(|u| u as usize);
            let line = site["line"].as_u64().unwrap_or(0) as usize;
            let column = site["column"].as_u64().unwrap_or(0) as usize;
            // the functions of the generate blocks around the call hide those of the module
            let near = innermost(m.funcs.iter().enumerate().filter(|(_, f)| f.unit == unit && f.name == name)
                .filter_map(|(i, f)| Some((f.region.filter(|r| within(r, line, column))?, i))));
            match near[..] {
                [] => {}
                [i] => return Some(func_ids.get(&(path.clone(), i)).copied().ok_or("ambiguous")),
                _ => return Some(Err("ambiguous")),
            }
            match block_imports(m, unit, func, line, column) {
                Err(()) => Some(Err("block_import")),
                Ok(imports) if imports.is_empty() => None,
                // a package that is not one of the repository may declare the name in the
                // block (`block_import`, as before)
                Ok(imports) => block_lookup(&imports, name, |p, n| scopes.package_funcs(p, n)).map(|r| r.map_err(|e| if e == "package_import" { "block_import" } else { e })),
            }
        };
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("verilog_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let name = site["callee"].as_str().unwrap_or("").to_owned();
            let instance = site["kind"].as_str() == Some("instance");
            let mut by_block = false;
            let outcome: Result<NodeId, &'static str> = if instance {
                if site["opaque"].as_bool() == Some(true) {
                    Err("opaque_macro")
                } else {
                    match modules.get(&name).map(Vec::as_slice) {
                        Some([id]) => Ok(*id),
                        Some([_, _, ..]) => Err("ambiguous"),
                        _ => Err("external"),
                    }
                }
            } else if let Some(p) = site["scope"].as_str() {
                // `p::f`: the function of package p
                match packages.get(p).map(Vec::as_slice) {
                    Some([(ppath, pi)]) => match scopes.scope(ppath, Some(*pi)).funcs.get(&name).map(Vec::as_slice) {
                        Some([id]) => Ok(*id),
                        Some([_, _, ..]) => Err("ambiguous"),
                        _ => Err("external"),
                    },
                    Some([_, _, ..]) => Err("ambiguous"),
                    _ if classes.contains(p) => Err("class_method"),
                    _ => Err("external"),
                }
            } else if let Some(module) = site["receiver"].as_str().and_then(|r| r.strip_prefix('=')) {
                // `u.f(…)` with `u` an instance: the function of its module (A-VLOG-1)
                match module_units.get(module).map(Vec::as_slice) {
                    Some([(mpath, unit)]) => match scopes.scope(mpath, Some(*unit)).funcs.get(&name).map(Vec::as_slice) {
                        Some([id]) => Ok(*id),
                        Some([_, _, ..]) => Err("ambiguous"),
                        _ => Err("hierarchical"),
                    },
                    _ => Err("hierarchical"),
                }
            } else if site["qualified"].as_bool() == Some(true) {
                Err("hierarchical")
            } else if let Some(r) = block_call(&site, &name) {
                // the block imports around the call are its innermost scope
                if r.is_ok() {
                    by_block = true;
                }
                r
            } else if caller_in_class || (fragment && site["unit"].is_null()) {
                // resolved (or kept open) by `resolve_class_calls`
                Err("class_method")
            } else if site["classItem"].as_bool() == Some(true) {
                // a method of a class-body fragment (virtual dispatch, as in a class)
                Err("class_method")
            } else {
                let unit = site["unit"].as_u64().map(|u| u as usize);
                let in_class = unit.and_then(|u| models.get(&path).and_then(|m| m.units.get(u))).is_some_and(|u| matches!(u.kind.as_str(), "class" | "interface_class"));
                if in_class {
                    Err("class_method")
                } else {
                    let scopes_of: Vec<Option<usize>> = match unit {
                        Some(u) => vec![Some(u), None],
                        None => vec![None],
                    };
                    let mut result = Err("external");
                    for s in scopes_of {
                        if let Some(r) = scopes.lookup(&path, s, &name) {
                            result = r;
                            break;
                        }
                    }
                    result
                }
            };
            let target = match outcome {
                Ok(id) => id,
                Err(reason) => {
                    site["reason"] = reason.into();
                    remaining.push(site);
                    continue;
                }
            };
            let (edge, resolver) = if instance { (EdgeType::Instantiates, "verilog_instance_v1") } else { (EdgeType::Calls, "verilog_scope_v1") };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", resolver)
                .with("resolved_by", if instance { "verilog_module" } else if by_block { "verilog_block_import" } else { "verilog_scope" })
                .with("is_direct", "true")
                .with("call_site_callee", name)
                .with("call_site_kind", if instance { "instance" } else { "call" })
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            if let Some(i) = site["instance"].as_str() {
                props = props.with("call_site_instance", i.to_owned());
            }
            for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column")] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            let _ = graph.add_edge(caller, target, edge, props);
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

fn class_edge(site: &Value, name: String, by: &str, consulted: &[String]) -> PropertyMap {
    let mut props = PropertyMap::new()
        .with("resolver_evidence_version", 1i64)
        .with("resolution_status", "resolved_static")
        .with("resolver", CLASS_RESOLVER)
        .with("resolved_by", by)
        .with("is_direct", "true")
        .with("call_site_callee", name)
        .with("call_site_kind", "call")
        .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
    for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column")] {
        if let Some(value) = site[source].as_i64() {
            props = props.with(destination, value);
        }
    }
    // the catalog versions the chain consulted, in catalog order
    if !consulted.is_empty() {
        let order = codegraph_verilog::uvm_catalog::versions();
        let listed: Vec<&String> = order.iter().filter(|v| consulted.contains(v)).collect();
        props = props.with("verilog_uvm_catalog", listed.iter().map(|v| v.as_str()).collect::<Vec<_>>().join(","));
    }
    props
}

/// `resolver` of the Calls edges of calls in class methods.
const CLASS_RESOLVER: &str = "verilog_class_scope_v1";
/// Sites `resolve_class_calls` removed from `unresolved_call_sites`, restored before every pass.
const CLASS_RESOLVED_SITES: &str = "verilog_class_resolved_sites";
/// IEEE 1800-2017 §18.6–§18.9, §8.7: methods every class has.
const BUILTIN_METHODS: &[&str] = &["randomize", "srandom", "get_randstate", "set_randstate", "pre_randomize", "post_randomize", "rand_mode", "constraint_mode", "new"];

type ClassKey = (String, usize);

struct ClassInfo {
    kind: String,
    parent: Option<usize>,
    lines: (i64, i64),
    /// relation, name, scope (`p::B`)
    clauses: Vec<(String, String, Option<String>)>,
}

/// A class a header clause names: a class of the repository, or a UVM class of the catalog (name, kind).
#[derive(Clone, PartialEq)]
enum Base {
    Repo(ClassKey),
    Uvm(String, &'static str),
}

/// the classes of the repository, their members and their bases.
struct Classes<'a> {
    models: &'a HashMap<String, Model>,
    func_ids: &'a HashMap<(String, usize), NodeId>,
    info: HashMap<ClassKey, ClassInfo>,
    by_name: HashMap<String, Vec<ClassKey>>,
    /// residual syntax error lines of each file
    errors: HashMap<String, Vec<i64>>,
    /// the fragment files of each class
    fragments: HashMap<ClassKey, Vec<String>>,
    by_base: HashMap<String, Vec<String>>,
    frags: &'a HashMap<String, FragCtx>,
    /// the parent unit of every unit (packages, modules, classes)
    unit_parents: HashMap<ClassKey, Option<usize>>,
}

struct Members {
    bodies: Vec<NodeId>,
    declared: bool,
    is_virtual: bool,
}

impl Classes<'_> {
    /// The class a clause names (the one class of the repository with that name, of the kind it needs;
    /// no class of the repository with that name, unscoped or `uvm_pkg::`, a UVM class of
    /// that kind in the catalog).
    fn clause_target(&self, of: &ClassKey, relation: &str, name: &str, scope: Option<&str>) -> Option<Base> {
        let kind = self.info.get(of)?.kind.as_str();
        let wanted = match (kind, relation) {
            ("class", "extends") => "class",
            ("class", "implements") | ("interface_class", "extends") => "interface_class",
            _ => return None,
        };
        match self.by_name.get(name).map(Vec::as_slice) {
            Some([one]) if one != of && self.info.get(one).is_some_and(|i| i.kind == wanted) => Some(Base::Repo(one.clone())),
            None if matches!(scope, None | Some("uvm_pkg")) && codegraph_verilog::uvm_catalog::has_class(name, wanted) => Some(Base::Uvm(name.to_owned(), wanted)),
            _ => None,
        }
    }

    /// whether the closure of the UVM class `u` declares `name` (Err: not known); the
    /// versions consulted are added to `consulted`.
    fn uvm_declares(u: &str, kind: &str, name: &str, consulted: &mut Vec<String>) -> Result<bool, ()> {
        use codegraph_verilog::uvm_catalog::{lookup, Lookup};
        match lookup(u, kind, name) {
            Lookup::Unknown => Err(()),
            Lookup::Declared => Ok(true),
            Lookup::NotDeclared(v) => {
                for x in v {
                    if !consulted.contains(&x) {
                        consulted.push(x);
                    }
                }
                Ok(false)
            }
        }
    }

    /// The bases a class header names, all resolved (Err: an unknown base or a macro/type parameter in the header).
    fn bases(&self, c: &ClassKey) -> Result<Vec<(String, Base)>, &'static str> {
        let Some(info) = self.info.get(c) else { return Err("external_base") };
        if self.models.get(&c.0).is_some_and(|m| m.macros.iter().any(|x| x.header && x.unit == Some(c.1))) {
            return Err("external_base");
        }
        let mut out = Vec::new();
        for (relation, name, scope) in &info.clauses {
            match self.clause_target(c, relation, name, scope.as_deref()) {
                Some(t) => out.push((relation.clone(), t)),
                None => return Err("external_base"),
            }
        }
        Ok(out)
    }

    /// Whether every member of the class body is visible (Err: the detail).
    fn body_known(&self, c: &ClassKey) -> Result<(), &'static str> {
        let (Some(info), Some(m)) = (self.info.get(c), self.models.get(&c.0)) else { return Err("class_partial") };
        if m.macros.iter().any(|x| !x.header && x.unit == Some(c.1)) {
            return Err("class_macro");
        }
        if self.errors.get(&c.0).is_some_and(|l| l.iter().any(|l| info.lines.0 <= *l && *l <= info.lines.1)) {
            return Err("class_partial");
        }
        for inc in m.includes.iter().filter(|i| i.unit == Some(c.1)) {
            let (_, names) = include_targets(self.models, &self.by_base, &c.0, &inc.name);
            let attributed = names.as_ref().and_then(|f| self.frags.get(f)) == Some(&FragCtx::Class(c.0.clone(), c.1));
            if !attributed {
                return Err("class_partial");
            }
        }
        for f in self.fragments.get(c).into_iter().flatten() {
            let Some(fm) = self.models.get(f) else { return Err("class_partial") };
            if fm.macros.iter().any(|x| x.unit.is_none()) {
                return Err("class_macro");
            }
            if self.errors.get(f).is_some_and(|l| !l.is_empty()) || fm.includes.iter().any(|i| i.unit.is_none()) {
                return Err("class_partial");
            }
        }
        Ok(())
    }

    /// The members `name` a class declares (in its body, out of block, in its fragments).
    fn members(&self, c: &ClassKey, name: &str) -> Members {
        let mut out = Members { bodies: Vec::new(), declared: false, is_virtual: false };
        let mut files: Vec<(&str, Option<usize>)> = vec![(c.0.as_str(), Some(c.1))];
        files.extend(self.fragments.get(c).into_iter().flatten().map(|f| (f.as_str(), None)));
        for (path, unit) in files {
            let Some(m) = self.models.get(path) else { continue };
            for (i, f) in m.funcs.iter().enumerate() {
                if f.unit == unit && f.name == name {
                    out.declared = true;
                    out.is_virtual |= f.is_virtual;
                    if let Some(&id) = self.func_ids.get(&(path.to_owned(), i)) {
                        out.bodies.push(id);
                    }
                }
            }
            for p in m.protos.iter().filter(|p| p.unit == unit && p.name == name) {
                out.declared = true;
                out.is_virtual |= p.is_virtual;
            }
        }
        out
    }

    /// All ancestors of a class (clauses, transitively), each known (Err otherwise): the classes of the repository
    /// and the UVM classes of the catalog the chain reaches (their own ancestors are the catalog's closure).
    fn ancestors(&self, c: &ClassKey) -> Result<(Vec<ClassKey>, Vec<(String, &'static str)>), &'static str> {
        let mut out: Vec<ClassKey> = Vec::new();
        let mut uvm: Vec<(String, &'static str)> = Vec::new();
        let mut todo = vec![c.clone()];
        while let Some(k) = todo.pop() {
            for (_, b) in self.bases(&k)? {
                match b {
                    Base::Repo(b) => {
                        if b == *c || out.contains(&b) {
                            continue;
                        }
                        self.body_known(&b)?;
                        out.push(b.clone());
                        todo.push(b);
                    }
                    Base::Uvm(u, kind) => {
                        if !uvm.iter().any(|(x, _)| *x == u) {
                            uvm.push((u, kind));
                        }
                    }
                }
            }
        }
        Ok((out, uvm))
    }

    /// The target of the unqualified call `name` in a method of class `c` (Ok: target, `resolved_by` and the versions
    /// of the UVM catalog consulted).
    fn lookup(&self, scopes: &Scopes, c: &ClassKey, name: &str) -> Result<(NodeId, &'static str, Vec<String>), &'static str> {
        if BUILTIN_METHODS.contains(&name) {
            return Err("builtin");
        }
        let Some(info) = self.info.get(c) else { return Err("class_partial") };
        let mut enclosing = Vec::new();
        let mut u = info.parent;
        while let Some(p) = u {
            if enclosing.contains(&p) {
                break;
            }
            enclosing.push(p);
            u = self.unit_parents.get(&(c.0.clone(), p)).copied().flatten();
        }
        if enclosing.iter().any(|&p| self.info.contains_key(&(c.0.clone(), p))) {
            return Err("nested_class");
        }
        let mut consulted: Vec<String> = Vec::new();
        let mut chain: Vec<ClassKey> = Vec::new();
        let mut cur = c.clone();
        loop {
            let m = self.members(&cur, name);
            if m.declared {
                // §8.20: a member bound statically only when provably not virtual
                let [target] = m.bodies[..] else { return Err("no_definition") };
                if m.is_virtual {
                    return Err("virtual_member");
                }
                let (ancestors, uvm) = self.ancestors(&cur).map_err(|_| "inherited_virtual_unproven")?;
                if ancestors.iter().any(|a| self.members(a, name).declared) {
                    return Err("inherited_virtual_unproven");
                }
                for (u, kind) in &uvm {
                    if Self::uvm_declares(u, kind, name, &mut consulted) != Ok(false) {
                        return Err("inherited_virtual_unproven");
                    }
                }
                return Ok((target, "verilog_class_member", consulted));
            }
            self.body_known(&cur)?;
            let bases = self.bases(&cur)?;
            chain.push(cur.clone());
            match bases.iter().find(|(r, _)| r == "extends" && self.info.get(&cur).is_some_and(|i| i.kind == "class")) {
                Some((_, Base::Repo(b))) if !chain.contains(b) => cur = b.clone(),
                Some((_, Base::Uvm(u, kind))) => match Self::uvm_declares(u, kind, name, &mut consulted) {
                    Ok(false) => break,
                    Ok(true) => return Err("uvm_member"),
                    Err(()) => return Err("external_base"),
                },
                Some(_) => return Err("external_base"),
                None => break,
            }
        }
        // not a member: the interface classes implemented along the chain do not declare it either
        for k in &chain {
            for (relation, i) in self.bases(k)? {
                if relation != "implements" {
                    continue;
                }
                let i = match i {
                    Base::Repo(i) => i,
                    Base::Uvm(u, kind) => match Self::uvm_declares(&u, kind, name, &mut consulted) {
                        Ok(false) => continue,
                        Ok(true) => return Err("virtual_member"),
                        Err(()) => return Err("external_base"),
                    },
                };
                self.body_known(&i)?;
                if self.members(&i, name).declared {
                    return Err("virtual_member");
                }
                let (ancestors, uvm) = self.ancestors(&i)?;
                for a in ancestors {
                    if self.members(&a, name).declared {
                        return Err("virtual_member");
                    }
                }
                for (u, kind) in &uvm {
                    match Self::uvm_declares(u, kind, name, &mut consulted) {
                        Ok(false) => {}
                        Ok(true) => return Err("virtual_member"),
                        Err(()) => return Err("external_base"),
                    }
                }
            }
        }
        // §23.8: the scopes around the class, then `$unit` of its file
        for p in enclosing {
            if let Some(r) = scopes.lookup(&c.0, Some(p), name) {
                return r.map(|t| (t, "verilog_class_scope", consulted));
            }
        }
        match scopes.lookup(&c.0, None, name) {
            Some(r) => r.map(|t| (t, "verilog_class_scope", consulted)),
            None => Err("external"),
        }
    }
}

impl Classes<'_> {
    /// the member a call on an object, on `this`, on `super` or on the class (`C::f`) reaches: the one
    /// of the class or of its bases, never a function around the class. `super` binds statically (§8.15), the others
    /// only to a member that is provably not virtual.
    fn member_call(&self, scopes: &Scopes, c: &ClassKey, name: &str, through_super: bool) -> Result<(NodeId, &'static str, Vec<String>), &'static str> {
        if !through_super {
            return self.lookup(scopes, c, name).and_then(|found| if found.1 == "verilog_class_member" { Ok(found) } else { Err("not_member") });
        }
        let mut cur = c.clone();
        for _ in 0..64 {
            let base = self.bases(&cur)?.into_iter().find(|(r, _)| r == "extends").map(|(_, b)| b).ok_or("not_member")?;
            let Base::Repo(b) = base else { return Err("external_base") };
            let m = self.members(&b, name);
            if m.declared {
                return if let [target] = m.bodies[..] { Ok((target, "verilog_class_member", Vec::new())) } else { Err("no_definition") };
            }
            self.body_known(&b)?;
            cur = b;
        }
        Err("not_member")
    }
}

/// calls in class methods (also of class-body fragments).
fn resolve_class_calls(graph: &mut CodeGraph) {
    // Recompute from scratch: drop this resolver's edges and restore the sites it resolved.
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.get_string("resolver") == Some(CLASS_RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let mut models: HashMap<String, Model> = HashMap::new();
    let mut func_ids: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut info: HashMap<ClassKey, ClassInfo> = HashMap::new();
    let mut parents: HashMap<ClassKey, Option<usize>> = HashMap::new();
    let mut errors: HashMap<String, Vec<i64>> = HashMap::new();
    let mut callers: Vec<NodeId> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        if !is_verilog(node) {
            continue;
        }
        let p = &node.properties;
        let path = p.get_string("path").unwrap_or("").to_owned();
        match node.node_type {
            NodeType::CodeFile => {
                if let Some(m) = p.get_string("verilog_model").and_then(|s| serde_json::from_str::<Model>(s).ok()) {
                    models.insert(path.clone(), m);
                }
                if let Some(raw) = p.get_string("parse_errors").and_then(|s| serde_json::from_str::<Vec<String>>(s).ok()) {
                    errors.insert(path.clone(), raw.iter().filter_map(|e| e.split(':').next()?.parse().ok()).collect());
                }
            }
            NodeType::Class => {
                // the calls on objects in the processes of a module
                if p.get_string(CLASS_RESOLVED_SITES).is_some() || p.get_string("unresolved_call_sites").is_some() {
                    callers.push(id);
                }
                if let (Some(i), Some(kind)) = (p.get_int("verilog_unit"), p.get_string("verilog_kind")) {
                    let key = (path.clone(), i as usize);
                    parents.insert(key.clone(), p.get_int("verilog_parent_unit").map(|u| u as usize));
                    if matches!(kind, "class" | "interface_class") {
                        let clauses = p
                            .get_string("verilog_supertypes")
                            .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())
                            .unwrap_or_default()
                            .iter()
                            .filter_map(|c| Some((c["relation"].as_str()?.to_owned(), c["name"].as_str()?.to_owned(), c["scope"].as_str().map(str::to_owned))))
                            .collect();
                        let lines = (p.get_int("line_start").unwrap_or(0), p.get_int("line_end").unwrap_or(i64::MAX));
                        info.insert(key, ClassInfo { kind: kind.to_owned(), parent: None, lines, clauses });
                    }
                }
            }
            NodeType::Function => {
                if let Some(i) = p.get_int("verilog_func") {
                    func_ids.insert((path.clone(), i as usize), id);
                    if p.get_string(CLASS_RESOLVED_SITES).is_some() || p.get_string("unresolved_call_sites").is_some() {
                        callers.push(id);
                    }
                }
            }
            _ => {}
        }
    }
    if callers.is_empty() || info.is_empty() {
        return;
    }
    for (key, i) in info.iter_mut() {
        i.parent = parents.get(key).copied().flatten();
    }
    let frags = fragments(&models);
    let mut by_name: HashMap<String, Vec<ClassKey>> = HashMap::new();
    for key in info.keys() {
        if let Some(u) = models.get(&key.0).and_then(|m| m.units.get(key.1)) {
            by_name.entry(u.name.clone()).or_default().push(key.clone());
        }
    }
    let mut fragment_files: HashMap<ClassKey, Vec<String>> = HashMap::new();
    for (file, ctx) in &frags {
        if let FragCtx::Class(p, u) = ctx {
            fragment_files.entry((p.clone(), *u)).or_default().push(file.clone());
        }
    }
    let classes = Classes {
        models: &models,
        func_ids: &func_ids,
        info,
        by_name,
        errors,
        fragments: fragment_files,
        by_base: files_by_base(&models),
        frags: &frags,
        unit_parents: parents,
    };
    let scopes = Scopes::new(&models, &func_ids, &frags);

    callers.sort();
    let mut edges: Vec<(NodeId, NodeId, PropertyMap)> = Vec::new();
    let mut updates: Vec<(NodeId, PropertyMap)> = Vec::new();
    for caller in callers {
        let node = graph.get_node(caller).unwrap();
        let p = &node.properties;
        let path = p.get_string("path").unwrap_or("").to_owned();
        let mut sites: Vec<Value> = p.get_string("unresolved_call_sites").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        let previous: Vec<Value> = p.get_string(CLASS_RESOLVED_SITES).and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        let restored = !previous.is_empty();
        for site in previous {
            if !sites.iter().any(|s| s["callSiteId"] == site["callSiteId"]) {
                sites.push(site);
            }
        }
        // the class of the method: its unit, or the class its fragment file belongs to (None: not a class method)
        let func = models.get(&path).and_then(|m| m.funcs.get(p.get_int("verilog_func")? as usize));
        let class: Option<Result<ClassKey, &'static str>> = match func.map(|f| f.unit) {
            Some(Some(u)) if classes.info.get(&(path.clone(), u)).is_some_and(|i| i.kind == "class") => Some(Ok((path.clone(), u))),
            Some(None) => match frags.get(&path) {
                Some(FragCtx::Class(cp, cu)) => Some(Ok((cp.clone(), *cu))),
                Some(FragCtx::Multi) => Some(Err("multi_class_fragment")),
                None => None,
            },
            _ => None,
        };
        let in_fragment = func.is_some_and(|f| f.unit.is_none());
        let mut remaining = Vec::new();
        let mut resolved = Vec::new();
        let mut changed = restored;
        for mut site in sites {
            let eligible = class.is_some()
                && (site["reason"].as_str() == Some("class_method") || site.get("classLookup").is_some())
                && site["kind"].as_str() == Some("call")
                && site["qualified"].as_bool() != Some(true)
                && site["scope"].is_null();
            // `x.f(…)` with `x` declared of a class, `this.f(…)`, `super.f(…)`, `C::f(…)`
            let member = !eligible && site["kind"].as_str() == Some("call") && matches!(site["reason"].as_str(), Some("hierarchical" | "class_method"))
                && site["qualified"].as_bool() == Some(true) && (site["receiver"].is_string() || site["scope"].is_string());
            let named = |n: &str| {
                // `p::C`: the class of package p
                let (package, class) = n.rsplit_once("::").map_or((None, n), |(p, c)| (Some(p), c));
                let mut found = classes.by_name.get(class).into_iter().flatten().filter(|k| package.is_none_or(|p| {
                    classes.unit_parents.get(*k).copied().flatten().and_then(|u| models.get(&k.0)?.units.get(u)).is_some_and(|u| u.name == p)
                }));
                found.next().filter(|_| found.next().is_none()).cloned()
            };
            let receiver = site["receiver"].as_str().or_else(|| site["scope"].as_str()).unwrap_or("").to_owned();
            let object = if !member { None } else if matches!(receiver.as_str(), "this" | "super") { class.clone().and_then(Result::ok) } else { named(&receiver) };
            if !eligible && object.is_none() {
                remaining.push(site);
                continue;
            }
            changed = true;
            let name = site["callee"].as_str().unwrap_or("").to_owned();
            if let Some(c) = object {
                // `C::f(…)` outside a class: a static method; there is no object for another one (§8.23)
                let needs_static = site["receiver"].is_null() && class.is_none() && !matches!(receiver.as_str(), "this" | "super");
                let reached = classes.member_call(&scopes, &c, &name, receiver == "super")
                    .and_then(|found| if needs_static && !graph.get_node(found.0).is_ok_and(|n| n.properties.get_bool("is_static") == Some(true)) { Err("not_static") } else { Ok(found) });
                match reached {
                    Ok((target, by, consulted)) => {
                        edges.push((caller, target, class_edge(&site, name, by, &consulted)));
                        resolved.push(site);
                    }
                    Err(detail) => {
                        site["classLookup"] = detail.into();
                        remaining.push(site);
                    }
                }
                continue;
            }
            if let Some(o) = site.as_object_mut() {
                o.remove("classLookup");
                o.remove("fragmentClass");
            }
            site["reason"] = "class_method".into();
            let class = class.clone().unwrap();
            if in_fragment {
                if let Ok((cp, cu)) = &class {
                    let name = models.get(cp).and_then(|m| m.units.get(*cu)).map(|u| u.name.clone()).unwrap_or_default();
                    site["fragmentClass"] = name.into();
                }
            }
            let outcome = class.and_then(|c| classes.lookup(&scopes, &c, &name));
            match outcome {
                Ok((target, by, consulted)) => {
                    edges.push((caller, target, class_edge(&site, name, by, &consulted)));
                    resolved.push(site);
                }
                Err(reason @ ("external" | "ambiguous" | "unresolved_include" | "package_import")) => {
                    // not a member: the answer of the scopes around the class
                    site["reason"] = reason.into();
                    site["classLookup"] = "not_member".into();
                    remaining.push(site);
                }
                Err(detail) => {
                    site["classLookup"] = detail.into();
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
        let props = node
            .properties
            .clone()
            .with("unresolved_calls", names)
            .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap())
            .with(CLASS_RESOLVED_SITES, serde_json::to_string(&resolved).unwrap());
        updates.push((caller, props));
    }
    for (from, to, props) in edges {
        let _ = graph.add_edge(from, to, EdgeType::Calls, props);
    }
    for (id, props) in updates {
        let _ = graph.update_node_properties(id, props);
    }
}

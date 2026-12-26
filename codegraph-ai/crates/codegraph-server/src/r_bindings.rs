// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! R call sites resolved to the
//! function R finds. The files of a package (`R/` next to a `DESCRIPTION` with `Package`)
//! are evaluated in collation order into one namespace: a site in a function body sees the
//! final binding of a name, a site at top level the latest binding made before it. A
//! script sees only its own bindings, unless it changes its bindings at run time. Locals of
//! enclosing functions and quoted code are never resolved.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Clone)]
struct Bound {
    /// (file order, start byte) in evaluation order
    at: (usize, usize),
    kind: String,
    function: Option<NodeId>,
    /// `X` of a value `X$new(…)`
    r6_new: Option<String>,
}

#[derive(Default)]
struct Namespace {
    /// name -> bindings in evaluation order
    names: HashMap<String, Vec<Bound>>,
    exports: Vec<String>,
    patterns: Vec<String>,
}

struct SourceFile {
    path: String,
    /// Some((package directory, order)) for the code of a package
    package: Option<(String, usize)>,
    dynamic_scope: bool,
}

fn parent(path: &str) -> String {
    Path::new(path).parent().map(|p| p.display().to_string()).unwrap_or_default()
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The binding visible at a site: the final one in a function body, else the latest before.
fn visible(bindings: &[Bound], at: Option<(usize, usize)>) -> Option<&Bound> {
    match at {
        None => bindings.last(),
        Some(at) => bindings.iter().rev().find(|b| b.at < at),
    }
}

fn outcome(bound: Option<&Bound>, resolver: &'static str) -> Result<(NodeId, &'static str), &'static str> {
    match bound {
        Some(Bound { function: Some(id), kind, .. }) if kind == "function" => Ok((*id, resolver)),
        Some(b) if b.kind == "conditional" => Err("conditional_definition"),
        Some(_) => Err("non_function_binding"),
        None => Err("external"),
    }
}

/// `R6Class(…, inherit = B)` → `Extends` to the only R6 class `B` of the repository;
/// `setRefClass(…, contains = "B")` to the only Reference class.
fn r6_extends(graph: &mut CodeGraph, marker: &str, parent_property: &str, resolver: &str) {
    let mut classes: HashMap<String, Vec<NodeId>> = HashMap::new();
    let mut children: Vec<(NodeId, String)> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if node.node_type != NodeType::Class || p.get_string("language") != Some("r") || p.get_string(marker) != Some("class") {
            continue;
        }
        classes.entry(p.get_string("name").unwrap_or("").to_owned()).or_default().push(id);
        if let Some(parent) = p.get_string(parent_property) {
            children.push((id, parent.to_owned()));
        }
    }
    for (child, parent) in children {
        let Some([target]) = classes.get(&parent).map(Vec::as_slice) else { continue };
        let target = *target;
        let exists = graph.get_edges_between(child, target).unwrap_or_default().iter().any(|e| graph.get_edge(*e).is_ok_and(|e| e.edge_type == EdgeType::Extends));
        if target != child && !exists {
            let _ = graph.add_edge(child, target, EdgeType::Extends, PropertyMap::new().with("resolver", resolver).with("resolved_by", resolver.trim_end_matches("_v1")));
        }
    }
}

/// an R6 class of the repository with its methods and the elements that are not methods.
struct R6Info {
    inherit: Option<String>,
    portable: Option<bool>,
    /// a Reference class (`setRefClass`): its methods see each other by their bare names
    reference: bool,
    /// a Reference class with members or a parent that are not written (`X$methods(…)` adds some)
    open: bool,
    /// name -> (public | private | active | method, method node)
    methods: HashMap<String, (String, NodeId)>,
    /// (public | private | active, name)
    fields: Vec<(String, String)>,
}

/// what a name of an R6 object is, looked up from a class up its `inherit` chain.
#[derive(Debug, PartialEq)]
enum Lookup {
    /// the method R6 binds for the name
    Method(NodeId),
    /// a field or an active binding: its value is what is called, not provable
    NotCallable(&'static str),
    /// no class of the chain declares it (the chain is complete)
    Missing,
    /// a parent of the chain is not one R6 class of the repository
    Unknown,
}

#[derive(Default)]
struct R6 {
    classes: HashMap<NodeId, R6Info>,
    by_name: HashMap<String, Vec<NodeId>>,
    /// R6 method -> its class
    owner: HashMap<NodeId, NodeId>,
    /// function nested (at any depth) in an R6 method -> the method's class, whose `self`,
    /// `private` and `super` the function captures
    enclosed: HashMap<NodeId, NodeId>,
    /// field name -> initial values (`null`, `new:X`, `other`) of every class declaring it
    field_values: HashMap<String, Vec<String>>,
}

impl R6 {
    fn collect(graph: &CodeGraph) -> R6 {
        let mut r6 = R6::default();
        for (id, node) in graph.iter_nodes() {
            let p = &node.properties;
            if node.node_type != NodeType::Class || p.get_string("language") != Some("r") || ![p.get_string("r_r6"), p.get_string("r_refclass")].contains(&Some("class")) {
                continue;
            }
            let fields = p
                .get_string_list_compat("r6_fields")
                .unwrap_or_default()
                .into_iter()
                .filter_map(|f| f.split_once(':').map(|(k, n)| (k.to_owned(), n.to_owned())))
                .collect();
            let portable = match p.get_string("r6_portable") {
                Some("false") => Some(false),
                Some("unknown") => None,
                _ => Some(true),
            };
            for value in p.get_string_list_compat("r6_field_values").unwrap_or_default() {
                if let Some((name, value)) = value.split_once('=') {
                    r6.field_values.entry(name.to_owned()).or_default().push(value.to_owned());
                }
            }
            r6.by_name.entry(p.get_string("name").unwrap_or("").to_owned()).or_default().push(id);
            let reference = p.get_string("r_refclass").is_some();
            let inherit = p.get_string(if reference { "r_refclass_contains" } else { "r6_inherit" }).map(str::to_owned);
            let open = p.get_bool("r_refclass_open") == Some(true);
            r6.classes.insert(id, R6Info { inherit, portable: if reference { Some(false) } else { portable }, reference, open, methods: HashMap::new(), fields });
        }
        // `X$methods(…)` gives a Reference class more methods
        if r6.classes.values().any(|c| c.reference) {
            for (_, node) in graph.iter_nodes().filter(|(_, n)| n.properties.get_string("language") == Some("r")) {
                let Some(raw) = node.properties.get_string("unresolved_call_sites").filter(|raw| raw.contains("\"methods\"")) else { continue };
                for site in serde_json::from_str::<Vec<Value>>(raw).unwrap_or_default().iter().filter(|s| s["member"] == true && s["rawCallee"] == "methods") {
                    for id in site["receiver"].as_str().and_then(|r| r6.by_name.get(r)).cloned().unwrap_or_default() {
                        r6.classes.get_mut(&id).into_iter().filter(|c| c.reference).for_each(|c| c.open = true);
                    }
                }
            }
        }
        for (_, edge) in graph.iter_edges() {
            if edge.edge_type != EdgeType::Contains || !r6.classes.contains_key(&edge.source_id) {
                continue;
            }
            let Ok(member) = graph.get_node(edge.target_id) else { continue };
            let kind = member.properties.get_string("r_r6").filter(|k| matches!(*k, "public" | "private" | "active"));
            let Some(kind) = kind.or_else(|| member.properties.get_string("r_refclass").filter(|k| *k == "method")) else { continue };
            let name = member.properties.get_string("name").unwrap_or("").to_owned();
            r6.owner.insert(edge.target_id, edge.source_id);
            r6.classes.get_mut(&edge.source_id).unwrap().methods.insert(name, (kind.to_owned(), edge.target_id));
        }
        // nested functions inherit the class of their enclosing R6 method
        let nested: Vec<(NodeId, NodeId)> = graph
            .iter_edges()
            .filter(|(_, e)| e.edge_type == EdgeType::Contains)
            .filter(|(_, e)| graph.get_node(e.target_id).is_ok_and(|n| n.node_type == NodeType::Function && n.properties.get_bool("r_nested") == Some(true)))
            .map(|(_, e)| (e.source_id, e.target_id))
            .collect();
        loop {
            let mut grew = false;
            for (parent, child) in &nested {
                if r6.enclosed.contains_key(child) {
                    continue;
                }
                if let Some(class) = r6.owner.get(parent).or_else(|| r6.enclosed.get(parent)).copied() {
                    r6.enclosed.insert(*child, class);
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        r6
    }

    /// The only R6 class of the repository with this name.
    fn unique(&self, name: &str) -> Option<NodeId> {
        match self.by_name.get(name).map(Vec::as_slice) {
            Some([id]) => Some(*id),
            _ => None,
        }
    }

    /// the class of a value `X$new(…)` (`X`) or `X(…)` (`X()`, a Reference class).
    fn constructed(&self, written: &str) -> Option<NodeId> {
        match written.strip_suffix("()") {
            Some(name) => self.unique(name).filter(|c| self.classes[c].reference),
            None => self.unique(written),
        }
    }

    /// Ok(None): no `inherit`; Err: a parent that is not one R6 class of the repository.
    fn parent(&self, class: NodeId) -> Result<Option<NodeId>, ()> {
        match &self.classes[&class].inherit {
            None => Ok(None),
            Some(name) => self.unique(name).filter(|p| self.classes[p].reference == self.classes[&class].reference).map(Some).ok_or(()),
        }
    }

    /// The name from `start` up the chain, among the public (`public`) and/or private (`private`) elements.
    fn lookup(&self, start: Option<NodeId>, name: &str, public: bool, private: bool) -> Lookup {
        let mut seen = HashSet::new();
        let mut current = start;
        while let Some(class) = current {
            if !seen.insert(class) {
                return Lookup::Unknown;
            }
            let info = &self.classes[&class];
            let visible = |kind: &str| match kind {
                "public" | "active" => public,
                "private" => private,
                "method" | "field" => true,
                _ => false,
            };
            if let Some((kind, id)) = info.methods.get(name).filter(|(k, _)| visible(k)) {
                return if kind == "active" { Lookup::NotCallable("r6_active") } else { Lookup::Method(*id) };
            }
            if info.fields.iter().any(|(k, n)| n == name && visible(k)) {
                return Lookup::NotCallable("r6_field");
            }
            if info.open {
                return Lookup::Unknown;
            }
            current = match self.parent(class) {
                Ok(parent) => parent,
                Err(()) => return Lookup::Unknown,
            };
        }
        Lookup::Missing
    }

    /// Whether an object of `class` may be of a repository class that redefines `name`: a descendant that declares it,
    /// or a class declaring it whose parent name is ambiguous (it may descend from `class`).
    fn overridden(&self, class: NodeId, name: &str) -> bool {
        self.classes.iter().any(|(id, info)| {
            if *id == class || !(info.open || info.methods.contains_key(name) || info.fields.iter().any(|(_, n)| n == name)) {
                return false;
            }
            let mut seen = HashSet::new();
            let mut current = *id;
            loop {
                if !seen.insert(current) {
                    return true;
                }
                match &self.classes[&current].inherit {
                    None => return false,
                    Some(parent) => match self.by_name.get(parent).map(Vec::as_slice) {
                        Some([p]) if *p == class => return true,
                        Some([p]) => current = *p,
                        Some([_, _, ..]) => return true,
                        _ => return false,
                    },
                }
            }
        })
    }

    /// a method found for a receiver that may be any descendant (`self`, `private`, bare name).
    fn dispatch(&self, class: NodeId, name: &str, found: Lookup) -> Option<Result<(NodeId, &'static str), &'static str>> {
        match found {
            Lookup::Method(_) if self.overridden(class, name) => Some(Err("r6_overridden")),
            Lookup::Method(target) => Some(Ok((target, if self.classes[&class].reference { "r_refclass_v1" } else { "r6_member_v1" }))),
            Lookup::NotCallable(reason) => Some(Err(reason)),
            Lookup::Missing => None,
            // a parent outside the repository: the name means what it means outside the class
            Lookup::Unknown if self.classes[&class].reference => None,
            Lookup::Unknown => Some(Err("r6_inherit_unknown")),
        }
    }
}

pub fn resolve(graph: &mut CodeGraph) {
    r6_extends(graph, "r_r6", "r6_inherit", "r6_inherit_v1");
    r6_extends(graph, "r_refclass", "r_refclass_contains", "r_refclass_contains_v1");
    let r6 = R6::collect(graph);
    // package directory -> (name, collate)
    let mut descriptions: HashMap<String, (String, Vec<String>)> = HashMap::new();
    let mut namespaces: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
    let mut sources: Vec<(NodeId, String, String, bool)> = Vec::new();
    // path -> names rebound outside a function frame (`<<-`, `assign`)
    let mut superassigned: HashMap<String, Vec<String>> = HashMap::new();
    // field -> the `X` of every write (None: not `X$new(…)`), and a write no field name proves
    let mut field_writes: HashMap<String, Vec<Option<String>>> = HashMap::new();
    let mut field_dynamic = false;
    let mut functions: HashMap<(String, i64), NodeId> = HashMap::new();
    let mut callers: Vec<NodeId> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if p.get_string("language") != Some("r") {
            continue;
        }
        let path = p.get_string("path").unwrap_or("").to_owned();
        match (node.node_type, p.get_string("r_kind")) {
            (NodeType::CodeFile, Some("description")) => {
                if let Some(package) = p.get_string("r_package") {
                    descriptions.insert(parent(&path), (package.to_owned(), p.get_string_list_compat("r_collate").unwrap_or_default()));
                }
            }
            (NodeType::CodeFile, Some("namespace")) => {
                namespaces.insert(parent(&path), (p.get_string_list_compat("r_exports").unwrap_or_default(), p.get_string_list_compat("r_export_patterns").unwrap_or_default()));
            }
            (NodeType::CodeFile, Some("source")) => {
                if let Some(names) = p.get_string_list_compat("r_superassigned") {
                    superassigned.insert(path.clone(), names);
                }
                field_dynamic |= p.get_bool("r6_field_dynamic").unwrap_or(false);
                for write in p.get_string("r6_field_writes").and_then(|w| serde_json::from_str::<Vec<Value>>(w).ok()).unwrap_or_default() {
                    if let Some(field) = write["field"].as_str() {
                        field_writes.entry(field.to_owned()).or_default().push(write["r6_new"].as_str().map(str::to_owned));
                    }
                }
                sources.push((id, path.clone(), p.get_string("r_bindings").unwrap_or("[]").to_owned(), p.get_bool("r_dynamic_scope").unwrap_or(false)));
            }
            (NodeType::Function, _) => {
                if let Some(index) = p.get_int("r_function") {
                    functions.insert((path.clone(), index), id);
                }
            }
            _ => {}
        }
        if p.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if callers.is_empty() {
        return;
    }
    callers.sort();

    // the files of each package, in collation order
    let mut members: HashMap<String, Vec<String>> = HashMap::new();
    for (_, path, _, _) in &sources {
        let dir = parent(path);
        if file_name(&dir) != "R" {
            continue;
        }
        let package_dir = parent(&dir);
        let Some((_, collate)) = descriptions.get(&package_dir) else { continue };
        if collate.is_empty() || collate.contains(&file_name(path)) {
            members.entry(package_dir).or_default().push(path.clone());
        }
    }
    for (dir, files) in members.iter_mut() {
        let collate = &descriptions[dir].1;
        if collate.is_empty() {
            files.sort_by(|a, b| file_name(a).as_bytes().cmp(file_name(b).as_bytes()));
        } else {
            files.sort_by_key(|f| collate.iter().position(|c| *c == file_name(f)));
        }
    }
    let mut files: HashMap<String, SourceFile> = HashMap::new();
    let mut spaces: HashMap<String, Namespace> = HashMap::new();
    let mut scripts: HashMap<String, Vec<(String, Bound)>> = HashMap::new();
    let order_of: HashMap<String, (String, usize)> =
        members.iter().flat_map(|(dir, list)| list.iter().enumerate().map(move |(i, f)| (f.clone(), (dir.clone(), i)))).collect();
    for (_, path, bindings, dynamic_scope) in &sources {
        let package = order_of.get(path).cloned();
        let list: Vec<Value> = serde_json::from_str(bindings).unwrap_or_default();
        let order = package.as_ref().map(|(_, i)| *i).unwrap_or(0);
        for b in list {
            let bound = Bound {
                at: (order, b["start_byte"].as_u64().unwrap_or(0) as usize),
                kind: b["kind"].as_str().unwrap_or("value").to_owned(),
                function: b["function"].as_i64().and_then(|i| functions.get(&(path.clone(), i)).copied()),
                r6_new: b["r6_new"].as_str().map(str::to_owned),
            };
            let name = b["name"].as_str().unwrap_or("").to_owned();
            match &package {
                Some((dir, _)) => spaces.entry(dir.clone()).or_default().names.entry(name).or_default().push(bound),
                None => scripts.entry(path.clone()).or_default().push((name, bound)),
            }
        }
        files.insert(path.clone(), SourceFile { path: path.clone(), package, dynamic_scope: *dynamic_scope });
    }
    for space in spaces.values_mut() {
        for list in space.names.values_mut() {
            list.sort_by_key(|b| b.at);
        }
    }
    for (dir, (exports, patterns)) in &namespaces {
        if descriptions.contains_key(dir) {
            let space = spaces.entry(dir.clone()).or_default();
            space.exports = exports.clone();
            space.patterns = patterns.clone();
        }
    }
    // names rebound by any file of a package (by directory) or of a script (by path)
    let mut rebound: HashMap<String, HashSet<String>> = HashMap::new();
    for (path, names) in &superassigned {
        let key = files.get(path).and_then(|f| f.package.as_ref().map(|(dir, _)| dir.clone())).unwrap_or_else(|| path.clone());
        rebound.entry(key).or_default().extend(names.iter().cloned());
    }
    // names any file rebinds with `assign`/`<<-` (a field written by `assign("n", …)`), and the
    // S3 accessors `$.K` / `[[.K` of the repository (operator, K)
    let rebound_anywhere: HashSet<String> = superassigned.values().flatten().cloned().collect();
    let accessors: HashSet<(&str, String)> = sources
        .iter()
        .flat_map(|(_, _, bindings, _)| serde_json::from_str::<Vec<Value>>(bindings).unwrap_or_default())
        .filter_map(|b| {
            let name = b["name"].as_str()?;
            name.strip_prefix("$.").map(|k| ("$", k.to_owned())).or_else(|| name.strip_prefix("[[.").map(|k| ("[[", k.to_owned())))
        })
        .collect();
    // package name -> directories
    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
    for (dir, (name, _)) in &descriptions {
        by_name.entry(name.clone()).or_default().push(dir.clone());
    }

    let resolve_site = |site: &Value, file: &SourceFile| -> Result<(NodeId, &'static str), &'static str> {
        if site["quoted"].as_bool().unwrap_or(false) {
            return Err("quoted");
        }
        if site["local"].as_bool().unwrap_or(false) {
            // a nested function bound once in the scope the name resolves to
            if let Some(target) = site["localTarget"].as_u64() {
                return Ok((target as NodeId, "r_local_function_v1"));
            }
            return Err("local_binding");
        }
        if site["member"].as_bool().unwrap_or(false) {
            return Err("dynamic_dispatch"); // x$f(): the function stored in an object
        }
        let name = site["rawCallee"].as_str().unwrap_or("");
        let in_function = site["inFunction"].as_bool().unwrap_or(false);
        if let Some(package) = site["package"].as_str() {
            let dir = match by_name.get(package).map(Vec::as_slice) {
                Some([dir]) => dir,
                Some([_, _, ..]) => return Err("ambiguous"),
                _ => return Err("external"),
            };
            let Some(space) = spaces.get(dir) else { return Err("external") };
            if site["operator"].as_str() == Some("::") && !exported(space, name)? {
                return Err("not_exported");
            }
            return outcome(space.names.get(name).and_then(|l| l.last()), "r_namespace_v1");
        }
        let at = (!in_function).then(|| (file.package.as_ref().map(|(_, i)| *i).unwrap_or(0), site["startByte"].as_u64().unwrap_or(0) as usize));
        match &file.package {
            Some((dir, _)) => {
                let bindings = spaces.get(dir).and_then(|s| s.names.get(name));
                outcome(bindings.and_then(|l| visible(l, at)), "r_namespace_v1")
            }
            None => {
                if file.dynamic_scope {
                    return Err("script_scope");
                }
                let bindings: Vec<Bound> =
                    scripts.get(&file.path).map(|l| l.iter().filter(|(n, _)| n == name).map(|(_, b)| b.clone()).collect()).unwrap_or_default();
                outcome(visible(&bindings, at), "r_script_v1")
            }
        }
    };

    // the R6 class `X` of a variable whose every binding visible from the file is `X$new(…)`
    // and that no function or `assign` rebinds
    let instance_of = |variable: &str, file: &SourceFile| -> Option<NodeId> {
        let (bindings, key): (Vec<&Bound>, &str) = match &file.package {
            Some((dir, _)) => (spaces.get(dir).and_then(|s| s.names.get(variable)).map(|l| l.iter().collect()).unwrap_or_default(), dir.as_str()),
            None if file.dynamic_scope => return None,
            None => (scripts.get(&file.path).map(|l| l.iter().filter(|(n, _)| n == variable).map(|(_, b)| b).collect()).unwrap_or_default(), file.path.as_str()),
        };
        if rebound.get(key).is_some_and(|names| names.contains(variable)) {
            return None;
        }
        let class = bindings.first()?.r6_new.as_ref()?;
        if !bindings.iter().all(|b| b.r6_new.as_ref() == Some(class)) {
            return None;
        }
        r6.constructed(class)
    };
    // the file's namespace (or the script) binds its own `name` (`get`, `.subset2`)
    let shadowed = |name: &str, file: &SourceFile| -> bool {
        match &file.package {
            Some((dir, _)) => spaces.get(dir).is_some_and(|s| s.names.contains_key(name)),
            None => scripts.get(&file.path).is_some_and(|l| l.iter().any(|(n, _)| n == name)),
        }
    };
    // the class `X` of every value of the field `n` in the repository
    let field_class = |field: &str| -> Option<NodeId> {
        if field_dynamic || rebound_anywhere.contains(field) {
            return None;
        }
        let mut classes = HashSet::new();
        for value in r6.field_values.get(field).into_iter().flatten() {
            match value.strip_prefix("new:") {
                Some(x) => {
                    classes.insert(x.to_owned());
                }
                None if value == "null" => {}
                None => return None,
            }
        }
        for write in field_writes.get(field).into_iter().flatten() {
            classes.insert(write.clone()?);
        }
        let [class] = classes.into_iter().collect::<Vec<_>>().try_into().ok()?;
        r6.unique(&class)
    };
    // `.subset2(B, "n")$f()`, `B[["n"]]$f()`, `B$n$f()`
    let field_site = |site: &Value, class: Option<NodeId>, file: &SourceFile, name: &str| -> Result<(NodeId, &'static str), &'static str> {
        let access = &site["receiverField"];
        let (Some(base), Some(field), Some(via)) = (access["base"].as_str(), access["field"].as_str(), access["via"].as_str()) else {
            return Err("expression_receiver");
        };
        if site["receiverLocal"].as_bool().unwrap_or(false) || (via == "subset2" && shadowed(".subset2", file)) {
            return Err("expression_receiver");
        }
        // an S3 accessor of an R6 class of the repository (or of R6) changes `$` / `[[`
        if via != "subset2" && accessors.iter().any(|(op, k)| *op == via && (k == "R6" || r6.by_name.contains_key(k))) {
            return Err("expression_receiver");
        }
        let found = match (base, class) {
            ("self", Some(c)) => r6.lookup(Some(c), field, true, false),
            ("private", Some(c)) => r6.lookup(Some(c), field, false, true),
            ("self" | "private" | "super", _) => return Err("expression_receiver"),
            (variable, _) => {
                // in a non-portable method the base may be a member of the object
                if let Some(c) = class.filter(|c| r6.classes[c].portable != Some(true)) {
                    if r6.lookup(Some(c), variable, true, true) != Lookup::Missing {
                        return Err("expression_receiver");
                    }
                }
                let Some(instance) = instance_of(variable, file) else { return Err("expression_receiver") };
                r6.lookup(Some(instance), field, true, false)
            }
        };
        match found {
            Lookup::NotCallable("r6_field") => {}
            Lookup::Unknown => return Err("r6_inherit_unknown"),
            _ => return Err("expression_receiver"),
        }
        let Some(value) = field_class(field) else { return Err("expression_receiver") };
        match r6.lookup(Some(value), name, true, false) {
            Lookup::Method(target) => Ok((target, "r6_field_v1")),
            Lookup::NotCallable(reason) => Err(reason),
            Lookup::Missing => Err("dynamic_dispatch"),
            Lookup::Unknown => Err("r6_inherit_unknown"),
        }
    };
    // Some(outcome) when the R6 rules decide the site
    let r6_site = |site: &Value, caller: NodeId, file: &SourceFile| -> Option<Result<(NodeId, &'static str), &'static str>> {
        if site["quoted"].as_bool().unwrap_or(false) || site["package"].is_string() {
            return None;
        }
        let name = site["rawCallee"].as_str().unwrap_or("");
        let class = r6.owner.get(&caller).or_else(|| r6.enclosed.get(&caller)).copied();
        if site["member"].as_bool().unwrap_or(false) {
            // `X$new(…)$f()`, `n <- X$new(…); n$f()` with `n` a local
            if let Some(object) = site["receiverNew"].as_str().and_then(|x| r6.constructed(x)) {
                return Some(match r6.lookup(Some(object), name, true, false) {
                    Lookup::Method(target) => Ok((target, if r6.classes[&object].reference { "r_refclass_v1" } else { "r6_instance_v1" })),
                    Lookup::NotCallable(reason) => Err(reason),
                    Lookup::Missing => Err("dynamic_dispatch"),
                    Lookup::Unknown => Err("r6_inherit_unknown"),
                });
            }
            // expression receivers
            if site["receiverKind"].as_str() == Some("expression") {
                return Some(Err("expression_receiver"));
            }
            if site["receiverField"].is_object() {
                return Some(field_site(site, class, file, name));
            }
            if site["receiverVia"].as_str() == Some("get") && shadowed("get", file) {
                return Some(Err("expression_receiver"));
            }
            if site["receiverLocal"].as_bool().unwrap_or(false) {
                return None;
            }
            let receiver = site["receiver"].as_str()?;
            let reference = class.filter(|c| r6.classes[c].reference);
            if let (".self", Some(c)) = (receiver, reference) {
                return r6.dispatch(c, name, r6.lookup(Some(c), name, true, false)).or(Some(Err("dynamic_dispatch")));
            }
            match (receiver, class.filter(|_| reference.is_none())) {
                ("self", Some(c)) => return r6.dispatch(c, name, r6.lookup(Some(c), name, true, false)).or(Some(Err("dynamic_dispatch"))),
                ("private", Some(c)) => return r6.dispatch(c, name, r6.lookup(Some(c), name, false, true)).or(Some(Err("dynamic_dispatch"))),
                // `super$f`: the parent's method, whatever the class of the object
                ("super", Some(c)) => {
                    return Some(match r6.parent(c) {
                        Err(()) => Err("r6_inherit_unknown"),
                        Ok(None) => Err("dynamic_dispatch"),
                        Ok(Some(parent)) => match r6.lookup(Some(parent), name, true, true) {
                            Lookup::Method(target) => Ok((target, "r6_member_v1")),
                            Lookup::NotCallable(reason) => Err(reason),
                            Lookup::Missing => Err("dynamic_dispatch"),
                            Lookup::Unknown => Err("r6_inherit_unknown"),
                        },
                    })
                }
                ("self" | "private" | "super", None) => return None,
                _ => {}
            }
            // in a non-portable method the receiver may be a member of the object
            if let Some(c) = class.filter(|c| r6.classes[c].portable != Some(true)) {
                if r6.lookup(Some(c), receiver, true, true) != Lookup::Missing {
                    return None;
                }
            }
            // `X$new(…)` runs the `initialize` of X or of a parent
            if let Some(class) = r6.unique(receiver).filter(|_| name == "new") {
                return Some(match r6.lookup(Some(class), "initialize", true, false) {
                    Lookup::Method(target) => Ok((target, if r6.classes[&class].reference { "r_refclass_v1" } else { "r6_constructor_v1" })),
                    Lookup::NotCallable(reason) => Err(reason),
                    Lookup::Missing => Err("default_constructor"),
                    Lookup::Unknown => Err("r6_inherit_unknown"),
                });
            }
            let instance = instance_of(receiver, file)?;
            return Some(match r6.lookup(Some(instance), name, true, false) {
                Lookup::Method(target) => Ok((target, if r6.classes[&instance].reference { "r_refclass_v1" } else { "r6_instance_v1" })),
                Lookup::NotCallable(reason) => Err(reason),
                Lookup::Missing => Err("dynamic_dispatch"),
                Lookup::Unknown => Err("r6_inherit_unknown"),
            });
        }
        // `X(…)` runs the `initialize` of the Reference class X or of a parent
        let generator = if site["local"] == true { None } else { r6.unique(name).filter(|c| r6.classes[c].reference) };
        if let Some(class) = generator {
            if matches!(resolve_site(site, file), Err("non_function_binding" | "external")) {
                return Some(match r6.lookup(Some(class), "initialize", true, false) {
                    Lookup::Method(target) => Ok((target, "r_refclass_v1")),
                    _ => Err("default_constructor"),
                });
            }
        }
        // a bare name in a method of a non-portable class: the object's members come before the namespace
        let c = class?;
        if site["local"].as_bool().unwrap_or(false) {
            return None;
        }
        // `callSuper(…)` in a method runs the parent's method of the same name
        if name == "callSuper" && r6.classes[&c].reference && r6.owner.contains_key(&caller) {
            let method = r6.classes[&c].methods.iter().find(|(_, (_, id))| *id == caller).map(|(n, _)| n.as_str()).unwrap_or("");
            return Some(match r6.parent(c).map(|parent| r6.lookup(parent, method, true, false)) {
                Ok(Lookup::Method(target)) => Ok((target, "r_refclass_v1")),
                _ => Err("r6_inherit_unknown"),
            });
        }
        match r6.classes[&c].portable {
            Some(true) => None,
            Some(false) => r6.dispatch(c, name, r6.lookup(Some(c), name, true, true)),
            None => (r6.lookup(Some(c), name, true, true) != Lookup::Missing).then_some(Err("r6_portable_unknown")),
        }
    };

    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        let Some(file) = files.get(&path) else { continue };
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("r_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let (callee, resolver) = match r6_site(&site, caller, file).unwrap_or_else(|| resolve_site(&site, file)) {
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
                .with("call_site_kind", "call")
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            if let Some(package) = site["package"].as_str() {
                props = props.with("call_site_qualifier", package.to_owned());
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

/// `export(f)` or a matching `exportPattern`; an unreadable pattern is not provable.
fn exported(space: &Namespace, name: &str) -> Result<bool, &'static str> {
    if space.exports.iter().any(|e| e == name) {
        return Ok(true);
    }
    for pattern in &space.patterns {
        match regex::Regex::new(pattern) {
            Ok(re) if re.is_match(name) => return Ok(true),
            Ok(_) => {}
            Err(_) => return Err("export_unknown"),
        }
    }
    Ok(false)
}

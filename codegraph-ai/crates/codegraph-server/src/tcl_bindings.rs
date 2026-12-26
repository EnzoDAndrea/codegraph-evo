// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Tcl command sites resolved as
//! Tcl looks command names up when they run: an unqualified name in the current namespace,
//! then in the global one; a relative qualified name below the current namespace, then from
//! the global one; an absolute name as written. A-TCL-1: a qualified name defined by exactly
//! one `proc` of the repository is that procedure (the tools that run the scripts do not
//! define it, and it is defined before it is called). Names whose meaning changes at run
//! time (`rename`, `interp alias`, `namespace import -force`) and Tcl builtins redefined by
//! the repository stay open; `namespace import` without `-force` and `namespace path`
//! leave open only names the namespace has no procedure of.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Deserialize)]
struct Proc {
    name: String,
    #[serde(default)]
    uplevel: Vec<usize>,
    /// a method of this class
    #[serde(default)]
    class: Option<String>,
}

/// a TclOO class: its methods, its superclasses as written with the namespace they are named in.
#[derive(Deserialize, Clone)]
struct Class {
    name: String,
    superclasses: Vec<String>,
    namespace: String,
    dynamic: bool,
}

/// `*` and `?` as `string match` reads them.
fn matches_pattern(pattern: &[u8], name: &[u8]) -> bool {
    match (pattern.first(), name.first()) {
        (None, None) => true,
        (Some(b'*'), _) => matches_pattern(&pattern[1..], name) || !name.is_empty() && matches_pattern(pattern, &name[1..]),
        (Some(b'?'), Some(_)) => matches_pattern(&pattern[1..], &name[1..]),
        (Some(p), Some(n)) if p == n => matches_pattern(&pattern[1..], &name[1..]),
        _ => false,
    }
}

/// the classes of the repository.
#[derive(Default)]
struct Classes {
    declared: HashMap<String, Vec<Class>>,
    methods: HashMap<(String, String), Vec<NodeId>>,
    /// The methods an object of a class not known has of its own.
    objects: HashSet<String>,
}

impl Classes {
    fn find(&self, namespace: &str, name: &str) -> Option<&str> {
        candidates(namespace, name).into_iter().find_map(|q| self.declared.get_key_value(&q).map(|(k, _)| k.as_str()))
    }

    /// The classes a class inherits from, itself first; `Err` when one is not known or a mixin, filter or forward may
    /// answer first.
    fn lineage(&self, class: &str) -> Result<Vec<String>, &'static str> {
        let mut out: Vec<String> = Vec::new();
        let mut queue = std::collections::VecDeque::from([class.to_owned()]);
        while let Some(c) = queue.pop_front() {
            if out.contains(&c) {
                continue;
            }
            for d in self.declared.get(&c).ok_or("external_class")? {
                if d.dynamic {
                    return Err("dynamic_dispatch");
                }
                for s in d.superclasses.iter().filter(|s| normalize(&format!("::{s}")) != "::oo::object") {
                    queue.push_back(self.find(&d.namespace, s).ok_or("external_class")?.to_owned());
                }
            }
            out.push(c);
        }
        Ok(out)
    }

    /// The method an object of exactly this class runs.
    fn method(&self, lineage: &[String], name: &str) -> Result<NodeId, &'static str> {
        if name != "constructor" && (self.objects.contains(name) || self.objects.contains("*")) {
            return Err("dynamic_dispatch");
        }
        for c in lineage {
            match self.methods.get(&(c.clone(), name.to_owned())).map(Vec::as_slice) {
                Some([id]) => return Ok(*id),
                Some([_, _, ..]) => return Err("ambiguous"),
                _ => {}
            }
        }
        Err("unknown_method")
    }

    /// Whether an object of a class below may run another method for the name, or run the methods in another order.
    fn overridden(&self, class: &str, name: &str, order: bool) -> bool {
        self.declared.keys().filter(|c| *c != class).any(|c| match self.lineage(c) {
            Ok(l) => l.iter().any(|x| x == class) && (self.methods.contains_key(&(c.clone(), name.to_owned())) && !order
                || order && self.declared[c].iter().map(|d| d.superclasses.len()).sum::<usize>() > 1),
            Err(_) => self.declared[c].iter().any(|d| d.superclasses.iter().any(|s| self.find(&d.namespace, s) == Some(class))),
        })
    }

    fn resolve(&self, site: &Value, own: Option<&str>) -> Option<Result<NodeId, &'static str>> {
        let method = &site["method"];
        let name = method["name"].as_str().unwrap_or("");
        let namespace = site["namespace"].as_str().unwrap_or("::");
        let callee = site["rawCallee"].as_str().unwrap_or("");
        Some(match method["how"].as_str() {
            Some("my") => {
                let own = own?;
                if self.overridden(own, name, false) { Err("overridable") } else { self.lineage(own).and_then(|l| self.method(&l, name)) }
            }
            Some("next") => {
                let own = own?;
                if self.overridden(own, name, true) { Err("overridable") } else { self.lineage(own).and_then(|l| self.method(&l[1..], name)) }
            }
            Some("object") => {
                let class = self.find(method["class"][1].as_str()?, method["class"][0].as_str()?)?;
                self.lineage(class).and_then(|l| self.method(&l, name))
            }
            Some("new") => {
                let class = self.find(namespace, callee)?;
                match self.lineage(class).and_then(|l| self.method(&l, "constructor")) {
                    Err("unknown_method") => Err("default_constructor"),
                    found => found,
                }
            }
            _ => return None,
        })
    }
}

#[derive(Deserialize)]
struct Import {
    name: String,
    force: bool,
    #[serde(default)]
    source: String,
}

#[derive(Deserialize)]
struct Model {
    procs: Vec<Proc>,
    dynamic: Vec<String>,
    #[serde(default)]
    shadowing: Vec<String>,
    #[serde(default)]
    imports: Vec<Import>,
    #[serde(default)]
    exports: Vec<String>,
    #[serde(default)]
    classes: Vec<Class>,
    /// the methods given to single objects (`*`: any)
    #[serde(default)]
    objects: Vec<String>,
}

/// Tcl 8.6 core commands (the crate's list): a site of one of them is never recorded, and a
/// repository `proc` with such a name makes that name unprovable.
const BUILTINS: &[&str] = &[
    "after", "append", "apply", "array", "auto_execok", "auto_import", "auto_load", "auto_mkindex", "auto_qualify", "auto_reset", "binary",
    "break", "case", "catch", "cd", "chan", "clock", "close", "concat", "continue", "coroutine", "dict", "encoding", "eof", "error", "eval",
    "exec", "exit", "expr", "fblocked", "fconfigure", "fcopy", "file", "fileevent", "flush", "for", "foreach", "format", "gets", "glob",
    "global", "history", "if", "incr", "info", "interp", "join", "lappend", "lassign", "lindex", "linsert", "list", "llength", "lmap", "load",
    "lrange", "lrepeat", "lreplace", "lreverse", "lsearch", "lset", "lsort", "namespace", "open", "package", "parray", "pid", "pkg_mkIndex",
    "proc", "puts", "pwd", "read", "regexp", "regsub", "rename", "return", "scan", "seek", "set", "socket", "source", "split", "string",
    "subst", "switch", "tailcall", "tcl_endOfWord", "tcl_findLibrary", "tcl_startOfNextWord", "tcl_startOfPreviousWord", "tcl_wordBreakAfter",
    "tcl_wordBreakBefore", "tell", "throw", "time", "trace", "try", "unknown", "unload", "unset", "update", "uplevel", "upvar", "variable",
    "vwait", "while", "yield", "yieldto", "zlib",
];

fn normalize(name: &str) -> String {
    let mut out = String::new();
    let mut colons = 0;
    for ch in name.chars() {
        if ch == ':' {
            colons += 1;
            continue;
        }
        if colons >= 2 {
            out.push_str("::");
        } else if colons == 1 {
            out.push(':');
        }
        colons = 0;
        out.push(ch);
    }
    out
}

/// The qualified names Tcl tries for a command name run in a namespace, in order.
fn candidates(namespace: &str, name: &str) -> Vec<String> {
    if name.starts_with("::") {
        return vec![normalize(name)];
    }
    let global = normalize(&format!("::{name}"));
    if namespace == "::" {
        return vec![global];
    }
    vec![normalize(&format!("{namespace}::{name}")), global]
}

pub fn resolve(graph: &mut CodeGraph) {
    // qualified name -> procedure nodes
    let mut procs: HashMap<String, Vec<NodeId>> = HashMap::new();
    let mut dynamic: HashSet<String> = HashSet::new();
    let mut shadowing: HashSet<String> = HashSet::new();
    let mut nodes_by_path: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut models: Vec<(String, Model)> = Vec::new();
    let mut callers: Vec<NodeId> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        if node.properties.get_string("language") != Some("tcl") {
            continue;
        }
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        if node.node_type == NodeType::CodeFile {
            if let Some(m) = node.properties.get_string("tcl_model").and_then(|s| serde_json::from_str::<Model>(s).ok()) {
                models.push((path.clone(), m));
            }
        }
        if node.node_type == NodeType::Function {
            if let Some(i) = node.properties.get_int("tcl_proc") {
                nodes_by_path.insert((path, i as usize), id);
            }
        }
        if node.properties.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if callers.is_empty() || models.is_empty() {
        return;
    }
    // an import into the global namespace counts for its file only (the scripts of a repository are
    // not one interpreter); an import into another namespace for that namespace in every file
    let mut file_dynamic: HashMap<String, HashSet<String>> = HashMap::new();
    let mut file_shadowing: HashMap<String, HashSet<String>> = HashMap::new();
    let mut uplevel: HashMap<NodeId, Vec<usize>> = HashMap::new();
    let mut classes = Classes::default();
    let mut class_of: HashMap<NodeId, String> = HashMap::new();
    let mut exports: Vec<String> = Vec::new();
    let mut imports: Vec<(String, &Import)> = Vec::new();
    for (path, m) in &models {
        classes.objects.extend(m.objects.iter().cloned());
        for class in &m.classes {
            classes.declared.entry(class.name.clone()).or_default().push(class.clone());
        }
        exports.extend(m.exports.iter().cloned());
        imports.extend(m.imports.iter().map(|i| (path.clone(), i)));
    }
    for (path, m) in &models {
        for (i, p) in m.procs.iter().enumerate() {
            if let Some(&id) = nodes_by_path.get(&(path.clone(), i)) {
                if let Some(class) = &p.class {
                    let method = p.name.rsplit("::").next().unwrap_or("").to_owned();
                    classes.methods.entry((class.clone(), method)).or_default().push(id);
                    class_of.insert(id, class.clone());
                    continue;
                }
                procs.entry(p.name.clone()).or_default().push(id);
                if !p.uplevel.is_empty() {
                    uplevel.insert(id, p.uplevel.clone());
                }
            }
        }
        dynamic.extend(m.dynamic.iter().cloned());
        shadowing.extend(m.shadowing.iter().cloned());
        for import in &m.imports {
            let global = import.name.rsplit_once("::").is_none_or(|(ns, _)| ns.is_empty());
            match (global, import.force) {
                (true, true) => file_dynamic.entry(path.clone()).or_default().insert(import.name.clone()),
                (true, false) => file_shadowing.entry(path.clone()).or_default().insert(import.name.clone()),
                (false, true) => dynamic.insert(import.name.clone()),
                (false, false) => shadowing.insert(import.name.clone()),
            };
        }
    }
    let in_set = |set: &HashSet<String>, qualified: &str| -> bool {
        if set.contains(qualified) {
            return true;
        }
        let namespace = qualified.rsplit_once("::").map(|(ns, _)| if ns.is_empty() { "::" } else { ns }).unwrap_or("::");
        set.contains(&format!("{namespace}::*")) || set.contains(&format!("{}::*", namespace.trim_end_matches(':')))
    };
    let empty = HashSet::new();
    // prefix patterns (`::ui_*`: names made at run time from a literal prefix, `interp alias {} ui_$p`)
    let prefixes: Vec<String> = dynamic.iter().filter(|p| !p.ends_with("::*")).filter_map(|p| p.strip_suffix('*').map(str::to_owned)).collect();
    let is_dynamic = |path: &str, qualified: &str| {
        in_set(&dynamic, qualified) || in_set(file_dynamic.get(path).unwrap_or(&empty), qualified) || prefixes.iter().any(|p| qualified.starts_with(p.as_str()))
    };
    let is_shadowed = |path: &str, qualified: &str| in_set(&shadowing, qualified) || in_set(file_shadowing.get(path).unwrap_or(&empty), qualified);

    // the procedure `namespace import` gives a name to in a namespace: the only one its patterns match
    // among those the source namespace exports (an import into the global namespace counts for its file)
    let imported = |path: &str, qualified: &str, own: bool| -> Option<NodeId> {
        let tail = qualified.rsplit("::").next().unwrap_or("");
        let mut found: HashSet<&str> = HashSet::new();
        for (at, i) in &imports {
            let (Some((into, pattern)), Some((from, _))) = (i.name.rsplit_once("::"), i.source.rsplit_once("::")) else { continue };
            if qualified.rsplit_once("::").map(|(ns, _)| ns) != Some(into) || !matches_pattern(pattern.as_bytes(), tail.as_bytes()) || into.is_empty() && at != path || own && !i.force {
                continue;
            }
            let name = format!("{from}::{tail}");
            if exports.iter().any(|e| e.rsplit_once("::").is_some_and(|(ns, p)| ns == from && matches_pattern(p.as_bytes(), tail.as_bytes()))) {
                if let Some((name, _)) = procs.get_key_value(&name) {
                    found.insert(name);
                }
            }
        }
        let [one] = found.into_iter().collect::<Vec<_>>().try_into().ok()?;
        let [id] = procs[one][..] else { return None };
        (!dynamic.contains(one)).then_some(id)
    };

    callers.sort();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        let mut changed = false;
        let mut remaining = Vec::new();
        // the procedure each command site of this caller reached
        let mut reached: HashMap<String, NodeId> = HashMap::new();
        for mut site in sites {
            // a braced argument is code of the caller only if the procedure called runs it with `uplevel 1`; else it is
            // no site at all
            if site["reason"].as_str() == Some("tcl_deferred") {
                changed = true;
                let outer = site["deferredOf"].as_str().and_then(|o| reached.get(o));
                let arg = site["deferredArg"].as_u64().unwrap_or(0) as usize;
                let runs = outer.and_then(|p| uplevel.get(p)).is_some_and(|params| arg >= 1 && params.contains(&(arg - 1)));
                if !runs {
                    continue;
                }
                site["reason"] = "tcl_scope".into();
                site["uplevel"] = true.into();
            }
            if site["reason"].as_str() != Some("tcl_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let name = site["rawCallee"].as_str().unwrap_or("").to_owned();
            let namespace = site["namespace"].as_str().unwrap_or("::").to_owned();
            // a builtin command is no site unless the repository renames or redefines
            // that very name (exact, not through a namespace pattern): then it stays open, never an edge
            if site["builtin"].as_bool().unwrap_or(false) {
                let qualified = candidates(&namespace, &name);
                let reason = if qualified.iter().any(|q| dynamic.contains(q.as_str()) || file_dynamic.get(&path).is_some_and(|d| d.contains(q.as_str()))) {
                    Some("dynamic_command")
                } else if qualified.iter().any(|q| procs.contains_key(q.as_str())) {
                    Some("redefined_builtin")
                } else {
                    None
                };
                if let Some(reason) = reason {
                    site["reason"] = reason.into();
                    remaining.push(site);
                }
                continue;
            }
            let mut outcome: Result<NodeId, &'static str> = Err("external");
            let method = classes.resolve(&site, class_of.get(&caller).map(String::as_str));
            for qualified in candidates(&namespace, &name).into_iter().filter(|_| method.is_none()) {
                if let Some(id) = imported(&path, &qualified, procs.contains_key(&qualified)) {
                    outcome = Ok(id);
                    break;
                }
                // a renamed, aliased or imported name, or a namespace path that answers first
                if is_dynamic(&path, &qualified) {
                    outcome = Err("dynamic_command");
                    break;
                }
                let bare = qualified.strip_prefix("::").unwrap_or(&qualified);
                if BUILTINS.contains(&bare) && procs.contains_key(&qualified) {
                    outcome = Err("redefined_builtin");
                    break;
                }
                match procs.get(&qualified).map(Vec::as_slice) {
                    Some([id]) => {
                        outcome = Ok(*id);
                        break;
                    }
                    Some([_, _, ..]) => {
                        outcome = Err("ambiguous");
                        break;
                    }
                    _ => {}
                }
                // an import without -force or a namespace path answers for a name the namespace has no
                // procedure of, before the global namespace
                if is_shadowed(&path, &qualified) {
                    outcome = Err("dynamic_command");
                    break;
                }
            }
            let callee = match method.unwrap_or(outcome) {
                Ok(id) => {
                    if let Some(at) = site["callSiteId"].as_str() {
                        reached.insert(at.to_owned(), id);
                    }
                    id
                }
                Err(reason) => {
                    site["reason"] = reason.into();
                    remaining.push(site);
                    continue;
                }
            };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", "tcl_proc_v1")
                .with("resolved_by", "tcl_proc")
                .with("is_direct", "true")
                .with("call_site_callee", name)
                .with("call_site_namespace", namespace)
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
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

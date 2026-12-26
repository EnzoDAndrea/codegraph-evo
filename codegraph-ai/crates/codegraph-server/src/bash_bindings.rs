// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! (author decision
//! 2026-10-27 «Verifica + marcatura»). A Bash call site whose script has `source`/`.` commands carries, from the
//! parser, the one top-level declaration the order of the script proves (`sourceOrder`: its start byte and every
//! `source` of the file, with whether it may run between the declaration and the site). Each sourced file is
//! verified for the callee name: a repository file (literal path with `/`, relative to the script's directory) is
//! safe when neither it nor the files it sources (transitively) declare a function of that name, `alias`/`unset` it,
//! or have `eval`/`enable`/expanded arguments; it is unsafe when it declares or aliases/unsets the name; else unknown
//! (dynamic or `PATH` lookup path, file not in the graph, dynamic commands, cycles). One unsafe source, or an unknown
//! one that may run between the declaration and the site, keeps the site open; all safe gives a proven `Calls`
//! edge; otherwise the edge is created marked `assumption: assumes_source_no_redefine` (`resolution_status:
//! assumed`, no `resolver_evidence_version`: never counted as proven). Recomputed from scratch on every pass.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

pub(crate) const RESOLVER: &str = "bash_source_order_v1";
const RESOLVED_SITES: &str = "bash_source_order_resolved_sites";
pub(crate) const ASSUMPTION: &str = "assumes_source_no_redefine";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Check {
    Safe,
    Unknown,
    Unsafe,
}

/// Where an entry of `sources` stands.
struct Position {
    at: (i64, i64),
    in_function: bool,
    /// start and end of the process it runs in, when not the script's (`( . lib )`, `. lib | …`, `. lib &`)
    process: Option<((i64, i64), (i64, i64))>,
}

#[derive(Default)]
struct BashFile {
    functions: HashSet<String>,
    /// the declarations of each function: (node, top level)
    declared: HashMap<String, Vec<(NodeId, bool)>>,
    positions: Vec<Position>,
    dynamic: bool,
    names: Vec<String>,
    sources: Vec<Option<String>>,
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

/// The repository file a literal `source` path names, relative to the directory of `from`.
fn sourced_path(from: &str, path: &str) -> Option<String> {
    if !path.contains('/') || path.contains(['$', '`', '~', '*', '?', '[']) {
        return None;
    }
    let base = Path::new(from).parent()?;
    Some(normalize(&base.join(path)).to_string_lossy().into_owned())
}

struct Files {
    files: HashMap<String, BashFile>,
}

impl Files {
    /// the function a command names when only one file the script sources declares it: the `source`
    /// runs before the call (`before`), the function is declared there once at the top level, and nothing else of the
    /// script or of the files it sources can bind the name.
    /// `at`: the call, or the function around it (`in_function`), which may run in any process.
    fn sourced(&self, path: &str, name: &str, at: (i64, i64), in_function: bool) -> Option<NodeId> {
        let script = self.files.get(path)?;
        if script.dynamic || script.functions.contains(name) || script.names.iter().any(|n| n == name) || script.sources.len() != script.positions.len() {
            return None;
        }
        let mut found = None;
        for (source, position) in script.sources.iter().zip(&script.positions) {
            let target = source.as_deref().and_then(|s| sourced_path(path, s))?;
            let check = self.check(&target, name, &mut vec![path.to_owned()]);
            if position.process.is_some_and(|(from, to)| in_function || at < from || to <= at) {
                // what another process loads is not declared here; a function called in it may see it
                if in_function && check != Check::Safe {
                    return None;
                }
                continue;
            }
            match check {
                Check::Safe => {}
                Check::Unknown => return None,
                Check::Unsafe => {
                    let file = self.files.get(&target)?;
                    let safe = file.sources.iter().all(|s| s.as_deref().and_then(|s| sourced_path(&target, s))
                        .is_some_and(|t| self.check(&t, name, &mut vec![path.to_owned(), target.clone()]) == Check::Safe));
                    let [(node, true)] = file.declared.get(name)?[..] else { return None };
                    if found.is_some_and(|f| f != node) || file.dynamic || !safe || position.in_function || position.at >= at || file.names.iter().any(|n| n == name) {
                        return None;
                    }
                    found = Some(node);
                }
            }
        }
        found
    }

    /// What the file `path` (and what it sources) can do to `name`; `stack` guards cycles.
    fn check(&self, path: &str, name: &str, stack: &mut Vec<String>) -> Check {
        if stack.iter().any(|p| p == path) {
            return Check::Unknown;
        }
        let Some(file) = self.files.get(path) else { return Check::Unknown };
        if file.functions.contains(name) || file.names.iter().any(|n| n == name) {
            return Check::Unsafe;
        }
        let mut worst = if file.dynamic { Check::Unknown } else { Check::Safe };
        stack.push(path.to_owned());
        for source in &file.sources {
            let check = match source.as_deref().and_then(|s| sourced_path(path, s)) {
                Some(target) => self.check(&target, name, stack),
                None => Check::Unknown,
            };
            worst = worst.max(check);
        }
        stack.pop();
        worst
    }
}

pub fn resolve(graph: &mut CodeGraph) {
    // drop this resolver's edges and restore the sites it resolved
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.get_string("resolver") == Some(RESOLVER) && e.properties.get_bool("bash_server_order") == Some(true))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let restored: Vec<_> = graph
        .iter_nodes()
        .filter_map(|(id, node)| {
            let previous: Vec<Value> = serde_json::from_str(node.properties.get_string(RESOLVED_SITES)?).ok()?;
            if previous.is_empty() {
                return None;
            }
            let mut sites: Vec<Value> = node.properties.get_string("unresolved_call_sites").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
            for site in previous {
                if !sites.iter().any(|s| s["callSiteId"] == site["callSiteId"]) {
                    sites.push(site);
                }
            }
            Some((id, sites))
        })
        .collect();
    for (id, sites) in restored {
        update_sites(graph, id, &sites, &[]);
    }

    let mut files: HashMap<String, BashFile> = HashMap::new();
    let mut functions: HashMap<(String, i64), NodeId> = HashMap::new();
    let mut callers = Vec::new();
    for (id, node) in graph.iter_nodes() {
        if node.properties.get_string("language") != Some("bash") {
            continue;
        }
        let Some(path) = node.properties.get_string("path") else { continue };
        match node.node_type {
            NodeType::CodeFile => {
                let events: Value = node.properties.get_string("bash_binding_events").and_then(|s| serde_json::from_str(s).ok()).unwrap_or(Value::Null);
                let entry = files.entry(path.to_owned()).or_default();
                entry.positions = events["positions"].as_array().map(|a| a.iter().map(|p| {
                    let place = |i: usize| p[3][i].as_i64().zip(p[3][i + 1].as_i64());
                    Position { at: (p[0].as_i64().unwrap_or(0), p[1].as_i64().unwrap_or(0)), in_function: p[2].as_bool().unwrap_or(true), process: place(0).zip(place(2)) }
                }).collect()).unwrap_or_default();
                entry.dynamic = events["dynamic"].as_bool().unwrap_or(false);
                entry.names = events["names"].as_array().map(|a| a.iter().filter_map(|n| n.as_str().map(str::to_owned)).collect()).unwrap_or_default();
                entry.sources = events["sources"].as_array().map(|a| a.iter().map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            }
            NodeType::Function => {
                if node.properties.get_bool("is_synthetic") != Some(true) {
                    let name = node.properties.get_string("name").unwrap_or("").to_owned();
                    let file = files.entry(path.to_owned()).or_default();
                    file.declared.entry(name.clone()).or_default().push((id, node.properties.get_bool("bash_top_level") == Some(true)));
                    file.functions.insert(name);
                    if let Some(start) = node.properties.get_int("declaration_start_byte") {
                        functions.insert((path.to_owned(), start), id);
                    }
                }
                if node.properties.get_string("unresolved_call_sites").is_some_and(|s| s.contains("\"sourceOrder\"") || s.contains("\"binding_mutation_unproven\"")) {
                    callers.push(id);
                }
            }
            _ => {}
        }
    }
    let files = Files { files };
    callers.sort();
    let mut edges = Vec::new();
    for caller in callers {
        let node = graph.get_node(caller).unwrap();
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        let sites: Vec<Value> = node.properties.get_string("unresolved_call_sites").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        let mut remaining = Vec::new();
        let mut resolved = Vec::new();
        for mut site in sites {
            let name = site["callee"].as_str().unwrap_or("").to_owned();
            let Some(order) = site.get("sourceOrder").cloned() else {
                // a script-level call runs where it stands, a function body when it is called
                let in_function = node.properties.get_string("execution_scope_kind") != Some("script");
                let at = if !in_function {
                    (site["line"].as_i64().unwrap_or(0), site["column"].as_i64().unwrap_or(0))
                } else {
                    (node.properties.get_int("line_start").unwrap_or(0), 0)
                };
                let open = site["reason"].as_str() == Some("binding_mutation_unproven") && site["isDirect"].as_bool() == Some(true);
                match open.then(|| files.sourced(&path, &name, at, in_function)).flatten() {
                    Some(target) => {
                        edges.push(Pending::Edge(caller, target, edge(&site, &name, false)));
                        resolved.push(site);
                    }
                    None => remaining.push(site),
                }
                continue;
            };
            let target = order["target"].as_i64().and_then(|start| functions.get(&(path.clone(), start)).copied());
            let mut between_unknown = false;
            let mut worst = Check::Safe;
            for source in order["sources"].as_array().into_iter().flatten() {
                let check = match source["path"].as_str().and_then(|p| sourced_path(&path, p)) {
                    Some(file) => files.check(&file, &name, &mut vec![path.clone()]),
                    None => Check::Unknown,
                };
                if check == Check::Unknown && source["between"].as_bool() != Some(false) {
                    between_unknown = true;
                }
                worst = worst.max(check);
            }
            let outcome = match (target, worst) {
                (None, _) => Err("missing_declaration"),
                (_, Check::Unsafe) => Err("source_redefines"),
                _ if between_unknown => Err("source_unknown_between"),
                (Some(t), Check::Safe) => Ok((t, false)),
                (Some(t), Check::Unknown) => Ok((t, true)),
            };
            match outcome {
                Ok((target, assumed)) => {
                    edges.push(Pending::Edge(caller, target, edge(&site, &name, assumed)));
                    resolved.push(site);
                }
                Err(reason) => {
                    site["sourceCheck"] = reason.into();
                    remaining.push(site);
                }
            }
        }
        update_sites_later(&mut edges, caller, remaining, resolved);
    }
    let mut updates = Vec::new();
    let mut calls = Vec::new();
    for item in edges {
        match item {
            Pending::Edge(from, to, props) => calls.push((from, to, props)),
            Pending::Sites(id, remaining, resolved) => updates.push((id, remaining, resolved)),
        }
    }
    for (from, to, props) in calls {
        let _ = graph.add_edge(from, to, EdgeType::Calls, props);
    }
    for (id, remaining, resolved) in updates {
        update_sites(graph, id, &remaining, &resolved);
    }
}

fn edge(site: &Value, name: &str, assumed: bool) -> PropertyMap {
    let props = PropertyMap::new()
        .with("resolver", RESOLVER)
        .with("resolved_by", RESOLVER)
        .with("bash_server_order", true)
        .with("is_direct", true)
        .with("binding", name.to_owned())
        .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned())
        .with("call_site_line", site["line"].as_i64().unwrap_or(0))
        .with("call_site_column", site["column"].as_i64().unwrap_or(0))
        .with("call_site_end_line", site["endLine"].as_i64().unwrap_or(0))
        .with("call_site_end_column", site["endColumn"].as_i64().unwrap_or(0));
    if assumed {
        props.with("resolution_status", "assumed").with("assumption", ASSUMPTION)
    } else {
        props.with("resolution_status", "resolved_static").with("resolver_evidence_version", 1i64)
    }
}

enum Pending {
    Edge(NodeId, NodeId, PropertyMap),
    Sites(NodeId, Vec<Value>, Vec<Value>),
}

fn update_sites_later(edges: &mut Vec<Pending>, caller: NodeId, remaining: Vec<Value>, resolved: Vec<Value>) {
    edges.push(Pending::Sites(caller, remaining, resolved));
}

fn update_sites(graph: &mut CodeGraph, id: NodeId, remaining: &[Value], resolved: &[Value]) {
    let mut names: Vec<String> = remaining.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
    names.sort();
    names.dedup();
    let Ok(node) = graph.get_node(id) else { return };
    let props = node
        .properties
        .clone()
        .with("unresolved_count", remaining.len() as i64)
        .with("unresolved_calls", names)
        .with("unresolved_call_sites", serde_json::to_string(remaining).unwrap())
        .with(RESOLVED_SITES, serde_json::to_string(resolved).unwrap());
    let _ = graph.update_node_properties(id, props);
}

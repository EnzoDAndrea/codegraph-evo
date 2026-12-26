// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Erlang cross-file
//! evidence. Module names are global atoms: `m:f(...)` / `fun m:f/N` (and a local call
//! that `-import(m, [f/N])` provides) resolve to the exported function f/N of the unique
//! file of the repository declaring `-module(m)`.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::HashMap;

/// marker of the edges of the macros, written again on every pass.
const MACRO_RESOLVER: &str = "erlang_macro_v1";

/// `-define(…)` as the parser reads it.
#[derive(Clone, serde::Deserialize)]
struct Define {
    name: String,
    arity: Option<usize>,
    atom: Option<String>,
    calls: Vec<(Option<String>, String, usize)>,
    conditional: bool,
}

/// The macros of a file: its own and those of the files it includes.
#[derive(Default)]
struct Macros {
    own: HashMap<NodeId, Vec<Define>>,
    includes: HashMap<NodeId, Vec<NodeId>>,
}

impl Macros {
    fn collect(graph: &CodeGraph) -> Self {
        let mut out = Macros::default();
        let mut by_name: HashMap<&str, Vec<(NodeId, &str)>> = HashMap::new();
        for (id, node) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::CodeFile && n.properties.get_string("language") == Some("erlang")) {
            if let Some(list) = node.properties.get_string("erlang_defines").and_then(|s| serde_json::from_str(s).ok()) {
                out.own.insert(id, list);
            }
            if let Some(path) = node.properties.get_string("path") {
                by_name.entry(path.rsplit('/').next().unwrap_or(path)).or_default().push((id, path));
            }
        }
        for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Imports && matches!(e.properties.get_string("erlang_directive"), Some("include" | "include_lib"))) {
            let Some(written) = graph.get_node(edge.target_id).ok().and_then(|n| n.properties.get_string("name")) else { continue };
            let tail = format!("/{}", written.trim_start_matches("../").trim_start_matches("./"));
            let found: Vec<NodeId> = by_name.get(written.rsplit('/').next().unwrap_or("")).into_iter().flatten().filter(|(_, p)| p.ends_with(&tail)).map(|(id, _)| *id).collect();
            if let [one] = found[..] {
                out.includes.entry(edge.source_id).or_default().push(one);
            }
        }
        out
    }

    /// The only definition of a macro a file sees.
    fn find(&self, file: NodeId, name: &str, arity: Option<usize>) -> Option<&Define> {
        let mut found = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut stack = vec![file];
        while let Some(f) = stack.pop() {
            if seen.insert(f) {
                found.extend(self.own.get(&f).into_iter().flatten().filter(|d| d.name == name && d.arity == arity));
                stack.extend(self.includes.get(&f).into_iter().flatten());
            }
        }
        match found[..] {
            [one] if !one.conditional => Some(one),
            _ => None,
        }
    }

    /// The module a written name stands for: itself, or the atom of the macro `?M`.
    fn module(&self, file: NodeId, written: &str, own: Option<&str>) -> Option<String> {
        let mut name = written.to_owned();
        for _ in 0..8 {
            match name.strip_prefix('?') {
                None => return Some(name),
                Some("MODULE") => return own.map(str::to_owned),
                Some(m) => name = self.find(file, m, None)?.atom.clone()?,
            }
        }
        None
    }
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let stale: Vec<_> = graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.get_string("resolver") == Some(MACRO_RESOLVER)).map(|(id, _)| id).collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let macros = Macros::collect(graph);
    let mut modules: HashMap<String, Vec<NodeId>> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if node.node_type == NodeType::CodeFile && p.get_string("language") == Some("erlang") {
            if let Some(module) = p.get_string("erlang_module") {
                modules.entry(module.to_owned()).or_default().push(id);
            }
        }
    }
    if modules.is_empty() {
        return;
    }
    // Exported functions per file; imports per file.
    let mut exported: HashMap<NodeId, HashMap<(String, i64), NodeId>> = HashMap::new();
    let mut owner: HashMap<NodeId, NodeId> = HashMap::new();
    let mut declared: HashMap<(NodeId, String, i64), NodeId> = HashMap::new();
    let mut imports: HashMap<NodeId, Vec<(String, Vec<String>)>> = HashMap::new();
    for (_, edge) in graph.iter_edges() {
        let Ok(source) = graph.get_node(edge.source_id) else { continue };
        if source.node_type != NodeType::CodeFile || source.properties.get_string("language") != Some("erlang") {
            continue;
        }
        match edge.edge_type {
            EdgeType::Contains => {
                let Ok(child) = graph.get_node(edge.target_id) else { continue };
                // `-callback` declarations are never call targets.
                if child.node_type != NodeType::Function || child.properties.get_bool("is_signature") == Some(true) {
                    continue;
                }
                owner.insert(edge.target_id, edge.source_id);
                let own = (edge.source_id, child.properties.get_string("name").unwrap_or("").to_owned(), child.properties.get_int("erlang_arity").unwrap_or(-1));
                declared.insert(own, edge.target_id);
                if child.properties.get_string("visibility") == Some("public") {
                    let key = (child.properties.get_string("name").unwrap_or("").to_owned(), child.properties.get_int("erlang_arity").unwrap_or(-1));
                    exported.entry(edge.source_id).or_default().insert(key, edge.target_id);
                }
            }
            EdgeType::Imports if edge.properties.get_string("erlang_directive") == Some("import") => {
                let Ok(module) = graph.get_node(edge.target_id) else { continue };
                let functions = edge.properties.get_string_list_compat("erlang_functions").unwrap_or_default();
                imports.entry(edge.source_id).or_default().push((module.properties.get_string("name").unwrap_or("").to_owned(), functions));
            }
            _ => {}
        }
    }
    let target = |module: &str, name: &str, arity: i64| -> Option<NodeId> {
        let [file] = modules.get(module)?.as_slice() else { return None };
        exported.get(file)?.get(&(name.to_owned(), arity)).copied()
    };

    // `?M(…)`: the functions the text of the macro calls
    let mut called: Vec<(NodeId, NodeId, PropertyMap)> = Vec::new();
    for (caller, file) in &owner {
        let Ok(node) = graph.get_node(*caller) else { continue };
        let Some(raw) = node.properties.get_string("erlang_macro_calls") else { continue };
        let path = node.properties.get_string("path").unwrap_or("");
        let own = graph.get_node(*file).ok().and_then(|f| f.properties.get_string("erlang_module"));
        for (name, arity, line, start, end) in serde_json::from_str::<Vec<(String, usize, i64, i64, i64)>>(raw).unwrap_or_default() {
            for (module, function, arity) in macros.find(*file, &name, Some(arity)).map(|d| d.calls.clone()).unwrap_or_default() {
                let arity = arity as i64;
                let own_function = || declared.get(&(*file, function.clone(), arity)).copied();
                let found = match module.map(|m| macros.module(*file, &m, own)) {
                    None => own_function(),
                    Some(Some(m)) if Some(m.as_str()) == own => own_function(),
                    Some(m) => m.and_then(|m| target(&m, &function, arity)),
                };
                let Some(found) = found else { continue };
                let props = PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", MACRO_RESOLVER)
                    .with("resolved_by", MACRO_RESOLVER)
                    .with("is_direct", "true")
                    .with("call_site_kind", "macro")
                    .with("call_site_callee", format!("?{name}"))
                    .with("call_site_arity", arity)
                    .with("call_site_id", format!("{path}:{line}:{start}:{function}"))
                    .with("call_site_line", line)
                    .with("call_site_start_byte", start)
                    .with("call_site_end_byte", end);
                called.push((*caller, found, props));
            }
        }
    }
    for (caller, callee, props) in called {
        let _ = graph.add_edge(caller, callee, EdgeType::Calls, props);
    }

    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("erlang") && n.properties.get_string("unresolved_call_sites").is_some())
        .map(|(id, _)| id)
        .collect();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let file = owner.get(&caller).copied();
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let total = sites.len();
        let mut remaining = Vec::new();
        for site in sites {
            let name = site["rawCallee"].as_str().unwrap_or("");
            let arity = site["arity"].as_i64().unwrap_or(-1);
            let resolved = match site["reason"].as_str() {
                Some("other_module") => site["module"].as_str()
                    .and_then(|m| match file {
                        // `?M:f(…)`
                        Some(f) if m.starts_with('?') => macros.module(f, m, None),
                        _ => Some(m.to_owned()),
                    })
                    .and_then(|m| target(&m, name, arity)).map(|t| (t, "erlang_remote_v1")),
                Some("imported") => {
                    let key = format!("{name}/{arity}");
                    let providers: Vec<&String> = file
                        .and_then(|f| imports.get(&f))
                        .into_iter()
                        .flatten()
                        .filter(|(_, functions)| functions.contains(&key))
                        .map(|(module, _)| module)
                        .collect();
                    match providers.as_slice() {
                        [module] => target(module, name, arity).map(|t| (t, "erlang_import_v1")),
                        _ => None,
                    }
                }
                _ => None,
            };
            let Some((callee, resolver)) = resolved else {
                remaining.push(site);
                continue;
            };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", resolver)
                .with("resolved_by", resolver)
                .with("is_direct", "true")
                .with("call_site_kind", site["kind"].as_str().unwrap_or("").to_owned())
                .with("call_site_callee", name.to_owned())
                .with("call_site_arity", arity)
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            if let Some(module) = site["module"].as_str() {
                props = props.with("call_site_module", module.to_owned());
            }
            for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            let _ = graph.add_edge(caller, callee, EdgeType::Calls, props);
        }
        if remaining.len() == total {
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
            .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        let _ = graph.update_node_properties(caller, props);
    }
}

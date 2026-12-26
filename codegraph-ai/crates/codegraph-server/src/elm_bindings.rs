// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Elm cross-file evidence.
//! Module names are global: a site whose module the source states (a qualified name
//! through an import alias, or a name an import exposes explicitly) resolves to the
//! top-level value or port of the unique module of the repository with that name that
//! exposes it. Names reached only through `exposing (..)` stay unresolved (the source
//! does not prove which import provides them).
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::HashMap;

pub(super) fn resolve(graph: &mut CodeGraph) {
    let mut modules: HashMap<String, Vec<NodeId>> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if node.node_type == NodeType::Class && p.get_string("language") == Some("elm") && p.get_string("elm_kind") == Some("module") {
            modules.entry(p.get_string("name").unwrap_or("").to_owned()).or_default().push(id);
        }
    }
    if modules.is_empty() {
        return;
    }
    // Top-level values and ports per module.
    let mut values: HashMap<NodeId, HashMap<String, Vec<NodeId>>> = HashMap::new();
    for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Contains) {
        let (Ok(parent), Ok(child)) = (graph.get_node(edge.source_id), graph.get_node(edge.target_id)) else { continue };
        if parent.properties.get_string("elm_kind") == Some("module")
            && parent.properties.get_string("language") == Some("elm")
            && matches!(child.properties.get_string("elm_kind"), Some("value" | "port"))
        {
            let name = child.properties.get_string("name").unwrap_or("").to_owned();
            values.entry(edge.source_id).or_default().entry(name).or_default().push(edge.target_id);
        }
    }
    let exposed = |graph: &CodeGraph, module: NodeId, name: &str| -> bool {
        let p = &graph.get_node(module).unwrap().properties;
        p.get_bool("elm_exposing_all") == Some(true) || p.get_string_list_compat("elm_exposing").is_some_and(|v| v.iter().any(|e| e == name))
    };

    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("elm") && n.properties.get_string("unresolved_call_sites").is_some())
        .map(|(id, _)| id)
        .collect();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let total = sites.len();
        let mut remaining = Vec::new();
        for mut site in sites {
            let name = site["rawCallee"].as_str().unwrap_or("").to_owned();
            let name = name.as_str();
            // several imports under one alias: the module that exposes the name (a repository
            // module by its exposing list; else the only candidate outside the repository, a package)
            if let Some(candidates) = site["moduleCandidates"].as_array().cloned() {
                let candidates: Vec<&str> = candidates.iter().filter_map(Value::as_str).collect();
                let exposing: Vec<&str> = candidates
                    .iter()
                    .copied()
                    .filter(|m| {
                        matches!(modules.get(*m).map(Vec::as_slice), Some([one])
                            if exposed(graph, *one, name) && values.get(one).is_some_and(|v| v.contains_key(name)))
                    })
                    .collect();
                let packages: Vec<&str> = candidates.iter().copied().filter(|m| !modules.contains_key(*m)).collect();
                let chosen = match (exposing.as_slice(), packages.as_slice()) {
                    ([one], _) => Some(*one),
                    ([], [one]) => Some(*one),
                    _ => None,
                };
                if let Some(chosen) = chosen {
                    site["module"] = Value::from(chosen);
                }
            }
            // a bare name nothing in the file binds, exposed by one module imported with `(..)` (Elm
            // refuses a name that two imports expose)
            if let Some(open) = site["openModules"].as_array() {
                let exposing: Vec<&str> = open.iter().filter_map(Value::as_str)
                    .filter(|m| matches!(modules.get(*m).map(Vec::as_slice), Some([one]) if exposed(graph, *one, name) && values.get(one).is_some_and(|v| v.contains_key(name))))
                    .collect();
                if let [one] = exposing[..] {
                    let one = Value::from(one);
                    site["module"] = one;
                    site["reason"] = "other_module".into();
                }
            }
            let resolved = (site["reason"].as_str() == Some("other_module"))
                .then(|| site["module"].as_str())
                .flatten()
                .and_then(|m| match modules.get(m).map(Vec::as_slice) {
                    Some([one]) => Some(*one),
                    _ => None,
                })
                .filter(|m| exposed(graph, *m, name))
                .and_then(|m| match values.get(&m).and_then(|v| v.get(name)).map(Vec::as_slice) {
                    Some([one]) => Some(*one),
                    _ => None,
                });
            let Some(callee) = resolved else {
                remaining.push(site);
                continue;
            };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", "elm_module_v1")
                .with("resolved_by", "elm_module_v1")
                .with("is_direct", "true")
                .with("call_site_callee", name.to_owned())
                .with("call_site_arity", site["arity"].as_i64().unwrap_or(0))
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            if let Some(module) = site["module"].as_str() {
                props = props.with("call_site_module", module.to_owned());
            }
            if site["callForm"].as_str() == Some("reference") {
                props = props.with("call_form", "reference");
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

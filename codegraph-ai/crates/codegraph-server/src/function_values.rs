// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! a repository function used as a value and not called at that point (`map(util, xs)`, `&Mod.f/1`,
//! `T::f`, `\&f`) is a reference: a `References` edge from the function around it to the proven target, never a `Calls`
//! edge (`reference_kind` = `function_value`, `resolver`, `resolution_status`, `line`, `column`).
//!
//! The resolvers of the languages decide the target with the rules of a call. A parser lists the function values of a
//! function in `function_value_sites`, each written as a call site whose `callSiteId` ends with `:value`; `inject` gives
//! them to the resolvers as open sites, `convert` turns the edges they make into references and takes the others back:
//! a value without a proven target is no open call. The list stays on the node, so every pass starts from it.
//!
//! Where the parser writes the values among its call sites (`KIND_OF_CALL`) `convert` lists the ones it turned into
//! references, for the passes after their target is parsed again; one without a target is an open site again.
use codegraph::{CodeGraph, Edge, EdgeId, EdgeType, NodeId, PropertyMap};
use serde_json::Value;
use std::collections::HashMap;

const SITES: &str = "function_value_sites";
/// The end of the `callSiteId` of a function value.
pub(crate) const SUFFIX: &str = ":value";
/// The languages whose parser writes a function named as a call site of a kind of its own.
const KIND_OF_CALL: &[&str] = &["elixir", "erlang", "perl", "php", "elm", "haskell", "ocaml"];
/// Marks a listed site that is an ordinary open site when it has no target.
const OPEN: &str = "openWithoutTarget";
/// The open sites before the resolvers of the nodes of those languages.
pub(crate) type Before = HashMap<NodeId, String>;
/// Marks the references written again on every pass.
const REWRITTEN: &str = "function_value_pass";

fn language(graph: &CodeGraph, id: NodeId) -> Option<String> {
    graph.get_node(id).ok()?.properties.get_string("language").map(str::to_owned)
}

/// Before the resolvers: the references of the last pass go, the function values become open sites.
pub(crate) fn inject(graph: &mut CodeGraph, within: impl Fn(&str) -> bool) -> Before {
    let stale: Vec<EdgeId> = graph.iter_edges()
        .filter(|(_, e)| match e.edge_type {
            EdgeType::References => e.properties.get_bool(REWRITTEN) == Some(true),
            EdgeType::Calls => e.properties.get_string("call_site_id").is_some_and(|id| listed(graph, e.source_id, id)),
            _ => false,
        })
        .filter(|(_, e)| language(graph, e.source_id).is_none_or(|l| within(&l)))
        .map(|(id, _)| id).collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let callers: Vec<(NodeId, PropertyMap, Vec<Value>)> = graph.iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language").is_some_and(&within))
        .filter_map(|(id, n)| Some((id, n.properties.clone(), serde_json::from_str(n.properties.get_string(SITES)?).ok()?)))
        .collect();
    for (id, props, values) in callers {
        let mut sites = open_sites(&props);
        sites.retain(|s| !is_value(s));
        sites.extend(values);
        let _ = graph.update_node_properties(id, props.with("unresolved_call_sites", serde_json::to_string(&sites).unwrap_or_default()));
    }
    graph.iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language").is_some_and(|l| KIND_OF_CALL.contains(&l) && within(l)))
        .filter_map(|(id, n)| Some((id, n.properties.get_string("unresolved_call_sites")?.to_owned())))
        .filter(|(_, raw)| ["\"reference\"", "\"capture\"", "\"ref\""].iter().any(|kind| raw.contains(kind)))
        .collect()
}

/// The site is in the list of its node: found again on every pass.
fn listed(graph: &CodeGraph, node: NodeId, site: &str) -> bool {
    site.ends_with(SUFFIX) && graph.get_node(node).is_ok_and(|n| n.properties.get_string(SITES).is_some_and(|raw| raw.contains(&serde_json::to_string(site).unwrap_or_default())))
}

pub(crate) fn open_sites(props: &PropertyMap) -> Vec<Value> {
    props.get_string("unresolved_call_sites").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
}

fn is_value(site: &Value) -> bool {
    site["callSiteId"].as_str().is_some_and(|id| id.ends_with(SUFFIX))
}

/// The resolver of the language made the edge for a function named, not applied.
fn names_function(graph: &CodeGraph, language: &str, edge: &Edge) -> bool {
    let p = &edge.properties;
    let evaluated = matches!(language, "elm" | "haskell" | "ocaml");
    if !evaluated && p.get_string("call_site_id").is_some_and(|id| id.ends_with(SUFFIX)) {
        return true;
    }
    let kind = p.get_string("call_site_kind");
    // naming a definition without parameters evaluates it: that stays a call
    let takes = |property: &str| graph.get_node(edge.target_id).is_ok_and(|n| {
        n.properties.get_int(property).unwrap_or(0) > 0 || n.properties.get_bool("function_type") == Some(true)
    });
    match language {
        "elixir" | "erlang" => kind == Some("capture"),
        "perl" => kind == Some("ref"),
        "php" => p.get_string("call_form") == Some("reference"),
        "elm" => p.get_string("call_form") == Some("reference") && takes("elm_params"),
        "haskell" => kind == Some("reference") && takes("haskell_params"),
        "ocaml" => kind == Some("reference") && takes("ocaml_params"),
        _ => false,
    }
}

/// After the resolvers: the edges of the function values become references; the values left open are no sites.
pub(crate) fn convert(graph: &mut CodeGraph, before: Before, within: impl Fn(&str) -> bool) {
    let mut before: HashMap<NodeId, Vec<Value>> = before.into_iter().map(|(id, raw)| (id, serde_json::from_str(&raw).unwrap_or_default())).collect();
    let mut found: HashMap<NodeId, Vec<Value>> = HashMap::new();
    let calls: Vec<(EdgeId, NodeId, NodeId, PropertyMap)> = graph.iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls)
        .filter(|(_, e)| language(graph, e.source_id).is_some_and(|l| within(&l) && names_function(graph, &l, e)))
        .map(|(id, e)| (id, e.source_id, e.target_id, e.properties.clone())).collect();
    for (id, source, target, call) in calls {
        let _ = graph.delete_edge(id);
        let resolver = call.get_string("resolver").unwrap_or("function_value_v1").to_owned();
        let mut site = call.get_string("call_site_id").unwrap_or("").to_owned();
        if !site.ends_with(SUFFIX) {
            if let Some(mut value) = before.get_mut(&source).and_then(|sites| sites.iter().position(|s| s["callSiteId"] == site.as_str()).map(|at| sites.swap_remove(at))) {
                site += SUFFIX;
                value["callSiteId"] = Value::from(site.as_str());
                value[OPEN] = Value::from(true);
                found.entry(source).or_default().push(value);
            }
        }
        let mut props = PropertyMap::new()
            .with("reference_kind", "function_value")
            .with("resolver", resolver.clone())
            .with("resolved_by", call.get_string("resolved_by").unwrap_or(&resolver).to_owned())
            .with("resolution_status", "resolved_static")
            .with("reference_site_id", site.clone())
            .with("line", call.get_int("call_site_line").unwrap_or(0))
            .with("column", call.get_int("call_site_column").unwrap_or(0));
        for (from, to) in [("call_site_start_byte", "start_byte"), ("call_site_end_byte", "end_byte")] {
            if let Some(byte) = call.get_int(from) {
                props = props.with(to, byte);
            }
        }
        // those of a parser stay with its file, the others are found again
        if site.ends_with(SUFFIX) && found.contains_key(&source) || listed(graph, source, &site) || call.get_string("flow").is_some() {
            props = props.with(REWRITTEN, true);
        }
        let _ = graph.add_edge(source, target, EdgeType::References, props);
    }
    for (id, sites) in found {
        let Ok(node) = graph.get_node(id) else { continue };
        let mut list: Vec<Value> = node.properties.get_string(SITES).and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        list.extend(sites);
        let props = node.properties.clone().with(SITES, serde_json::to_string(&list).unwrap_or_default());
        let _ = graph.update_node_properties(id, props);
    }
    let callers: Vec<(NodeId, PropertyMap)> = graph.iter_nodes()
        .filter(|(_, n)| n.properties.get_string(SITES).is_some() && n.properties.get_string("language").is_some_and(&within))
        .map(|(id, n)| (id, n.properties.clone())).collect();
    for (id, props) in callers {
        let mut sites = open_sites(&props);
        if !sites.iter().any(is_value) {
            continue;
        }
        // an ordinary open site again, listed no more
        let mut again: Vec<String> = Vec::new();
        for site in sites.iter_mut().filter(|s| is_value(s) && s[OPEN] == true) {
            let id = site["callSiteId"].as_str().unwrap_or("").to_owned();
            site["callSiteId"] = Value::from(id.trim_end_matches(SUFFIX));
            site.as_object_mut().map(|s| s.remove(OPEN));
            again.push(id);
        }
        sites.retain(|s| !is_value(s));
        let mut props = props;
        if !again.is_empty() {
            let mut list: Vec<Value> = props.get_string(SITES).and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
            list.retain(|s| !again.iter().any(|id| s["callSiteId"] == id.as_str()));
            props = props.with(SITES, serde_json::to_string(&list).unwrap_or_default());
        }
        write_open(graph, id, props, sites);
    }
}

/// The open sites of a node, with their names and their number.
pub(crate) fn write_open(graph: &mut CodeGraph, id: NodeId, props: PropertyMap, sites: Vec<Value>) {
    let mut names: Vec<String> = Vec::new();
    for callee in sites.iter().filter_map(|s| s["callee"].as_str()) {
        if !names.iter().any(|n| n == callee) {
            names.push(callee.to_owned());
        }
    }
    let count = sites.len() as i64;
    let props = props.with("unresolved_call_sites", serde_json::to_string(&sites).unwrap_or_default()).with("unresolved_calls", names).with("unresolved_count", count);
    let _ = graph.update_node_properties(id, props);
}

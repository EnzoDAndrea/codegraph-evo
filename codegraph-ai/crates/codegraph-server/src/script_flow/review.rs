// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! (findings in): the Python, TypeScript and
//! JavaScript resolvers that run first link a call by the text of its name and of its receiver. Here every edge of theirs is
//! read again through the scopes and the assignments of the source: an edge the source contradicts goes to the
//! proved target, or its site is left open.
use super::eval::Scripts;
use super::ir::{B, E, FuncKind};
use super::references::Reference;
use super::Outcome;
use codegraph::{CodeGraph, EdgeId, EdgeType, NodeId, PropertyMap};
use serde_json::{json, Value as Json};
use std::collections::{HashMap, HashSet};

/// The resolvers whose edges are read again. The first two write while a file is parsed: an edge taken away is
/// kept on the caller ([`KEPT`]) and given back before the next resolution, which decides again.
const WHILE_PARSING: &[&str] = &["typescript_lexical_v1", "typescript_instance_new_v1"];
const AFTER_PARSING: &[&str] = &["python_scoped_v1", "typescript_receiver_type_v1", "import_binding_v1"];
const KEPT: &str = "script_reviewed_edges";
/// Marks the site of an edge taken away: the resolution that comes next does not find it open.
pub(crate) const REVIEWED: &str = "reviewed";

pub(crate) struct Review {
    edge: EdgeId,
    caller: NodeId,
    target: NodeId,
    props: PropertyMap,
    site: Json,
    /// The proved targets: several when the receiver is one of several classes.
    now: Vec<(NodeId, &'static str)>,
}

fn site_of(props: &PropertyMap) -> Json {
    let mut site = json!({"callee": props.get_string("call_site_callee").or_else(|| props.get_string("binding")).unwrap_or(""), REVIEWED: true});
    for (key, name) in [("call_site_line", "line"), ("call_site_column", "column"), ("call_site_end_line", "endLine"), ("call_site_end_column", "endColumn"),
        ("call_site_start_byte", "startByte"), ("call_site_end_byte", "endByte")] {
        if let Some(v) = props.get_int(key) {
            site[name] = v.into();
        }
    }
    // the edge is at the line of the name, the site at the line it starts
    if let Some(start) = props.get_int("call_site_start_line") {
        site["nameLine"] = site["line"].clone();
        site["line"] = start.into();
    }
    for (key, name) in [("call_site_id", "callSiteId"), ("call_site_kind", "kind")] {
        if let Some(v) = props.get_string(key) {
            site[name] = v.into();
        }
    }
    site
}

impl Scripts<'_> {
    /// The edges of the callers whose language `within` accepts that the source contradicts.
    /// `values` are the functions used as values: anyone may call them.
    pub(crate) fn review(&self, within: impl Fn(&str) -> bool, values: &[Reference]) -> Vec<Review> {
        let handed: HashSet<NodeId> = values.iter().map(|r| r.1).collect();
        let mut by_path: HashMap<&str, Vec<(EdgeId, NodeId, NodeId, &PropertyMap)>> = HashMap::new();
        for (id, e) in self.graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Calls) {
            let Some(resolver) = e.properties.get_string("resolver") else { continue };
            if !WHILE_PARSING.contains(&resolver) && !AFTER_PARSING.contains(&resolver) {
                continue;
            }
            let Ok(caller) = self.graph.get_node(e.source_id) else { continue };
            if !caller.properties.get_string("language").is_some_and(&within) {
                continue;
            }
            let Some(path) = caller.properties.get_string("path") else { continue };
            by_path.entry(path).or_default().push((id, e.source_id, e.target_id, &e.properties));
        }
        let mut paths: Vec<_> = by_path.into_iter().collect();
        paths.sort_unstable_by_key(|(path, _)| *path);
        let mut out = Vec::new();
        for (path, mut edges) in paths {
            if crate::index_operation::quiesce_pending() {
                break;
            }
            edges.sort_unstable_by_key(|e| e.0);
            for (edge, caller, target, props) in edges {
                let site = site_of(props);
                let now = match self.decide(path, &site) {
                    Outcome::Edge(t, flow) if t != target => vec![(t, flow)],
                    Outcome::Alternatives(all, flow) if all[..] != [target] => all.into_iter().map(|t| (t, flow)).collect(),
                    Outcome::Construct { class: t, .. } if t != target && self.graph.get_node(target).is_ok_and(|n| n.node_type != codegraph::NodeType::Function) => vec![(t, "construct")],
                    Outcome::Held(held) if held != Some(target) => Vec::new(),
                    Outcome::Blocked | Outcome::Typed(_) => Vec::new(),
                    Outcome::Unknown if props.get_string("resolver") == Some("python_scoped_v1") && self.from_parameter(path, &site, &handed) => Vec::new(),
                    _ => continue,
                };
                out.push(Review { edge, caller, target, props: props.clone(), site, now });
            }
        }
        out
    }
}

impl Scripts<'_> {
    /// The receiver is a parameter without a type of a function that is also a value: returned, passed on, decorated. The calls
    /// in sight do not tell what it gets.
    fn from_parameter(&self, path: &str, site: &Json, handed: &HashSet<NodeId>) -> bool {
        let Some((unit, callee)) = self.callee_of(path, site) else { return false };
        let mut e = callee;
        for _ in 0..12 {
            let x = unit.expr(e);
            e = match &x.kind {
                E::Attr(object, _) | E::Same(object) => *object,
                E::Name(name) => {
                    let Some(binds) = self.owner_of(&unit, x.scope, name).and_then(|s| unit.scopes[s as usize].binds.get(name)) else { return false };
                    let parameter = binds.iter().find_map(|b| if let B::Param(f, i, _) = b.kind { Some((f, i)) } else { None });
                    if let Some((f, i)) = parameter {
                        let func = unit.func(f);
                        return func.params.get(i).is_some_and(|p| p.ty.is_none()) && (func.replaced || func.kind == FuncKind::Value || self.node_of(&unit, f).is_some_and(|id| handed.contains(&id)));
                    }
                    match binds.iter().find_map(|b| if let B::Value { value: Some(v), .. } = b.kind { Some(v) } else { None }) {
                        Some(v) => v,
                        None => return false,
                    }
                }
                _ => return false,
            };
        }
        false
    }
}

/// Applies the reviews: the edge goes; its site gets the proved target (`link`) or is listed as open.
pub(crate) fn apply(graph: &mut CodeGraph, reviews: Vec<Review>, link: impl Fn(&Json, &'static str) -> PropertyMap) {
    let mut kept: HashMap<NodeId, Vec<Json>> = HashMap::new();
    let mut open: HashMap<NodeId, Vec<Json>> = HashMap::new();
    for r in reviews {
        let _ = graph.delete_edge(r.edge);
        if r.props.get_string("resolver").is_some_and(|name| WHILE_PARSING.contains(&name)) {
            kept.entry(r.caller).or_default().push(json!({"target": r.target, "props": serde_json::to_value(&r.props).unwrap_or_default()}));
        }
        for (target, flow) in &r.now {
            let props = link(&r.site, flow);
            let props = if r.now.len() > 1 { crate::watcher::type_flow::alternative_props(props, flow, r.now.len()) } else { props };
            let _ = graph.add_edge(r.caller, *target, EdgeType::Calls, props);
        }
        if r.now.is_empty() {
            open.entry(r.caller).or_default().push(r.site);
        }
    }
    for (id, all) in kept {
        if let Ok(node) = graph.get_node(id) {
            let props = node.properties.clone().with(KEPT, serde_json::to_string(&all).unwrap_or_default());
            let _ = graph.update_node_properties(id, props);
        }
    }
    for (id, sites) in open {
        change_sites(graph, id, |all| all.extend(sites));
    }
}

fn change_sites(graph: &mut CodeGraph, id: NodeId, change: impl FnOnce(&mut Vec<Json>)) {
    let Ok(node) = graph.get_node(id) else { return };
    let mut sites: Vec<Json> = node.properties.get_string("unresolved_call_sites").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
    let named = |sites: &[Json], name: &str| sites.iter().any(|s| s["callee"].as_str() == Some(name));
    let before = sites.clone();
    change(&mut sites);
    // the names without a site stay listed
    let mut names: Vec<String> = node.properties.get_string_list_compat("unresolved_calls").unwrap_or_default().into_iter()
        .filter(|name| named(&sites, name) || !named(&before, name)).collect();
    for site in &sites {
        if let Some(callee) = site["callee"].as_str() {
            if !names.iter().any(|n| n == callee) {
                names.push(callee.to_owned());
            }
        }
    }
    let props = node.properties.clone()
        .with("unresolved_call_sites", serde_json::to_string(&sites).unwrap_or_default())
        .with("unresolved_count", names.len().max(sites.len()) as i64)
        .with("unresolved_calls", names);
    let _ = graph.update_node_properties(id, props);
}

/// Gives back what the reviews of the last resolution took away, before a new one decides.
pub(crate) fn restore(graph: &mut CodeGraph, within: impl Fn(&str) -> bool) {
    let callers: Vec<(NodeId, Option<String>, bool)> = graph.iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language").is_some_and(&within))
        .filter_map(|(id, n)| {
            let kept = n.properties.get_string(KEPT).filter(|s| s.len() > 2).map(str::to_owned);
            let marked = n.properties.get_string("unresolved_call_sites").is_some_and(|s| s.contains("\"reviewed\":true"));
            (kept.is_some() || marked).then_some((id, kept, marked))
        }).collect();
    for (id, kept, marked) in callers {
        if marked {
            change_sites(graph, id, |all| all.retain(|s| s[REVIEWED] != Json::Bool(true)));
        }
        let Some(kept) = kept else { continue };
        for one in serde_json::from_str::<Vec<Json>>(&kept).unwrap_or_default() {
            let (Some(target), Ok(props)) = (one["target"].as_u64(), serde_json::from_value::<PropertyMap>(one["props"].clone())) else { continue };
            if graph.get_node(target).is_ok() {
                let _ = graph.add_edge(id, target, EdgeType::Calls, props);
            }
        }
        if let Ok(node) = graph.get_node(id) {
            let props = node.properties.clone().with(KEPT, "[]");
            let _ = graph.update_node_properties(id, props);
        }
    }
}

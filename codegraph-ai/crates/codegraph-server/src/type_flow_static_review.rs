// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the calls of Java, C# and Kotlin have one authority, the static evaluator. The resolvers of each
//! language link by name and count first; an edge the evaluator does not reach goes, and its site is decided like the open
//! ones (JAVA-01 to JAVA-13, CS-03 to CS-06, KT-04, KT-05).
use super::super::{alternative_props, edge_props, site_id, Decision, Family};
use super::World;
use codegraph::{CodeGraph, EdgeId, EdgeType, NodeId, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

type Edges = Vec<(NodeId, NodeId, PropertyMap)>;
type Updates = Vec<(NodeId, Vec<Value>, HashSet<usize>)>;

/// The site a resolver linked, as the parsers write the open ones.
fn site_of(f: Family, props: &PropertyMap) -> Option<Value> {
    if let Some(site) = props.get_string("java_site").and_then(|s| serde_json::from_str(s).ok()) {
        return Some(site);
    }
    let int = |key: &str| props.get_int(key);
    let id = props.get_string("call_site_id")?;
    let callee = props.get_string("call_site_callee").or(props.get_string("binding")).unwrap_or("");
    let mut site = serde_json::json!({"callee": callee, "callSiteId": id, "line": int("call_site_line"), "isDirect": true, "reason": "static_types_unproven"});
    if f == Family::Kotlin {
        site["startByte"] = int("call_site_start_byte")?.into();
        site["endByte"] = int("call_site_end_byte")?.into();
        site["kind"] = "call".into();
        return Some(site);
    }
    // `path:line:column:end line:end column`, where the call starts
    let at: Vec<i64> = id.rsplitn(5, ':').take(4).filter_map(|x| x.parse().ok()).collect();
    let [end_column, end_line, column, line] = at.as_slice() else { return None };
    site["startLine"] = (*line).into();
    if f == Family::Java && site["line"].as_i64() != Some(*line) {
        // an open site keeps the line its expression starts on
        site["nameLine"] = site["line"].take();
        site["line"] = (*line).into();
    }
    site["column"] = (*column).into();
    site["endLine"] = (*end_line).into();
    site["endColumn"] = (*end_column).into();
    if props.get_bool("conditional") == Some(true) {
        site["guarded"] = true.into();
    }
    Some(site)
}

/// The resolvers whose edges the evaluator reads again.
fn reviewed(resolver: &str) -> bool {
    ["java_", "csharp_", "kotlin_"].iter().any(|p| resolver.starts_with(p))
}

/// Decides every call of the files; the result is the edges to take away.
pub(in crate::watcher::type_flow) fn decide_all(graph: &CodeGraph, world: &World, files: &[(Family, String)], open: &mut HashMap<(Family, String), Vec<NodeId>>, edges: &mut Edges, updates: &mut Updates) -> Vec<(EdgeId, NodeId, String)> {
    let wanted: HashSet<&str> = files.iter().map(|(_, p)| p.as_str()).collect();
    let mut linked: HashMap<&str, Vec<(EdgeId, NodeId)>> = HashMap::new();
    for (id, e) in graph.iter_edges() {
        if e.edge_type != EdgeType::Calls || !e.properties.get_string("resolver").is_some_and(reviewed) {
            continue;
        }
        let Some(path) = graph.get_node(e.source_id).ok().and_then(|n| n.properties.get_string("path")).and_then(|p| wanted.get(p)) else { continue };
        linked.entry(path).or_default().push((id, e.source_id));
    }
    let mut gone = Vec::new();
    for (f, path) in files {
        // in the order of the source: what is remembered on the way must not depend on the order of the graph
        let mut callers = open.remove(&(*f, path.clone())).unwrap_or_default();
        callers.sort_by_key(|&c| (graph.get_node(c).ok().and_then(|n| n.properties.get_int("line_start")), c));
        if crate::index_operation::quiesce_pending() {
            break;
        }
        let mut sites: Vec<(NodeId, Vec<Value>)> = Vec::new();
        for caller in callers {
            let Ok(node) = graph.get_node(caller) else { continue };
            sites.push((caller, node.properties.get_string("unresolved_call_sites").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()));
        }
        let mut touched = HashSet::new();
        let mut again = linked.remove(path.as_str()).unwrap_or_default();
        let place = |id: EdgeId| graph.get_edge(id).ok().map(|e| (e.properties.get_int("call_site_line"), e.properties.get_string("call_site_id").map(str::to_owned)));
        again.sort_by_cached_key(|&(id, caller)| (place(id), caller, id));
        for (id, caller) in again {
            let Ok(edge) = graph.get_edge(id) else { continue };
            let Some(site) = site_of(*f, &edge.properties) else { continue };
            // a source that is not there, or has changed since it was parsed, says nothing
            if !world.locates(path, &site) {
                continue;
            }
            let decided = world.decide(path, &site);
            // Kotlin `C(…)` that runs the `invoke` of the companion: the call names the class too, the edge to it stays
            if let Some(Decision::Edge(target, _)) = &decided {
                if world.companion_invoke(edge.target_id, *target) {
                    let list = match sites.iter().position(|(c, _)| *c == caller) {
                        Some(i) => &mut sites[i].1,
                        None => {
                            sites.push((caller, Vec::new()));
                            &mut sites.last_mut().unwrap().1
                        }
                    };
                    if !list.iter().any(|s| s["callSiteId"] == site["callSiteId"]) {
                        list.push(site);
                    }
                    continue;
                }
            }
            let same = match decided {
                Some(Decision::Edge(target, _)) => target == edge.target_id,
                Some(Decision::Alternatives(targets, _)) => targets.contains(&edge.target_id),
                _ => false,
            };
            if !same {
                touched.insert(caller);
                gone.push((id, caller, site["callSiteId"].as_str().unwrap_or("").to_owned()));
                match sites.iter_mut().find(|(c, _)| *c == caller) {
                    Some((_, list)) => list.push(site),
                    None => sites.push((caller, vec![site])),
                }
            }
        }
        for (caller, mut sites) in sites {
            let mut resolved = HashSet::new();
            let mut changed = false;
            for (ordinal, site) in sites.iter_mut().enumerate() {
                let id = site_id(site, path, caller, ordinal);
                match world.decide(path, site) {
                    Some(Decision::Edge(target, flow)) => {
                        edges.push((caller, target, edge_props(site, &id, flow)));
                        resolved.insert(ordinal);
                    }
                    Some(Decision::Alternatives(targets, kind)) => {
                        for target in &targets {
                            edges.push((caller, *target, alternative_props(edge_props(site, &id, kind), kind, targets.len())));
                        }
                        resolved.insert(ordinal);
                    }
                    Some(Decision::Typed(ty, via)) => {
                        site["flowType"] = ty.into();
                        site["flowVia"] = via.into();
                        changed = true;
                    }
                    _ => {}
                }
            }
            if !resolved.is_empty() || changed || touched.contains(&caller) {
                updates.push((caller, sites, resolved));
            }
        }
    }
    gone
}

/// Takes the edges away, and the sites from the lists the receiver passes keep to link them again.
pub(in crate::watcher::type_flow) fn reopen(graph: &mut CodeGraph, gone: Vec<(EdgeId, NodeId, String)>) {
    let mut sites: HashMap<NodeId, HashSet<String>> = HashMap::new();
    for (id, caller, site) in gone {
        let _ = graph.delete_edge(id);
        sites.entry(caller).or_default().insert(site);
    }
    for (caller, ids) in sites {
        let Ok(node) = graph.get_node(caller) else { continue };
        let mut props = node.properties.clone();
        for key in ["java_receiver_resolved_sites", "csharp_receiver_resolved_sites"] {
            let Some(list) = props.get_string(key).and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok()) else { continue };
            let left: Vec<&Value> = list.iter().filter(|s| !s["callSiteId"].as_str().is_some_and(|x| ids.contains(x))).collect();
            props = props.with(key, serde_json::to_string(&left).unwrap_or_default());
        }
        let _ = graph.update_node_properties(caller, props);
    }
}

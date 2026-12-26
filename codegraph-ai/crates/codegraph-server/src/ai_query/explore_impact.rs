// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! R2+R4: evidence-based impact of the explore seeds.
//!
//! Incoming traversal over the proven edges of the immutable view, independent of the generic
//! expansion: every dependent has its relation, direction, depth, edge path and grade; multiple
//! paths stay paths (not extra symbols), cycles terminate on identity, hubs are capped with a
//! counter. Candidates (legacy Calls without evidence, unresolved call sites with a compatible
//! name) are listed apart and never counted as proven. Counts are traversal-scoped (they include
//! entries a byte budget later omits) and carry exact / lower_bound quality.
use super::*;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// Incoming edges followed per node; the rest is counted as `impact_hub_cap`.
pub(super) const HUB_CAP: usize = 20;
/// Additional paths kept per dependent; the rest is counted.
pub(super) const ALTERNATE_PATHS: usize = 3;
/// Call sites of the first hop kept per dependent.
const CALL_SITES: usize = 8;

pub(super) struct ImpactOutcome {
    pub items: Vec<Value>,
    pub candidates: Vec<Value>,
    pub files: Vec<Value>,
    /// Proven edges every item and alternate path relies on (merged into `relations`).
    pub edges: Vec<Value>,
    /// Dependents in discovery order (merged into `symbols`).
    pub nodes: Vec<NodeId>,
    pub summary: Value,
    /// Global omissions (distinct `impact_*` reasons, no double counting with the expansion).
    pub omissions: Vec<Value>,
}

struct Reached {
    depth: usize,
    nodes: Vec<NodeId>,
    edges: Vec<u64>,
    alternates: Vec<(Vec<NodeId>, Vec<u64>)>,
    alternate_count: usize,
}

/// the simple-name helper of callers and impact (`.`, `:`, `/`, `->`, `\\`, `<…>`).
fn simple_name(name: &str) -> String {
    crate::domain::node_props::simple_callee_name(name)
}

/// What the traversal reads of an open site before it knows whether it will be returned.
#[derive(Default, Deserialize)]
struct OpenSite<'a> {
    #[serde(default)]
    line: Option<Value>,
    #[serde(borrow, default, rename = "receiverClass")]
    receiver_class: Option<&'a serde_json::value::RawValue>,
}

pub(super) fn traverse(
    view: &ExploreView,
    targets: &[NodeId],
    max_depth: usize,
    max_nodes: usize,
    max_candidates: usize,
    deadline: Instant,
) -> ImpactOutcome {
    let mut reached: HashMap<NodeId, Reached> = HashMap::new();
    let mut order: Vec<NodeId> = Vec::new();
    let target_set: HashSet<NodeId> = targets.iter().copied().collect();
    let mut queue = VecDeque::new();
    for target in targets {
        if view.symbols.contains_key(target) && !reached.contains_key(target) {
            reached.insert(
                *target,
                Reached { depth: 0, nodes: vec![*target], edges: Vec::new(), alternates: Vec::new(), alternate_count: 0 },
            );
            queue.push_back(*target);
        }
    }
    let mut proven_edges: BTreeMap<u64, Value> = BTreeMap::new();
    let mut depth_boundary: HashSet<NodeId> = HashSet::new();
    let mut node_limited: HashSet<NodeId> = HashSet::new();
    let mut hub_omitted = 0usize;
    let mut timed_out = false;
    let mut expanded: Vec<NodeId> = Vec::new();
    let first_edge = |source: NodeId, target: NodeId| -> Option<u64> {
        view.edges
            .get(&(source, target))
            .and_then(|edges| edges.first())
            .map(|edge| edge.id)
    };
    while let Some(node) = queue.pop_front() {
        if Instant::now() >= deadline {
            timed_out = true;
            break;
        }
        let depth = reached[&node].depth;
        let sources = view.incoming.get(&node).cloned().unwrap_or_default();
        if depth >= max_depth {
            depth_boundary.extend(sources.into_iter().filter(|s| !reached.contains_key(s)));
            continue;
        }
        expanded.push(node);
        let mut sources = sources;
        if sources.len() > HUB_CAP {
            hub_omitted += sources.len() - HUB_CAP;
            sources.truncate(HUB_CAP);
        }
        let (base_nodes, base_edges) = {
            let r = &reached[&node];
            (r.nodes.clone(), r.edges.clone())
        };
        for source in sources {
            let Some(edge_id) = first_edge(source, node) else {
                continue;
            };
            if target_set.contains(&source) || base_nodes.contains(&source) {
                // A cycle back to a target or into the own path: identity already visited.
                if reached.contains_key(&source) {
                    for edge in view.edge_values(source, node) {
                        if let Some(id) = edge["edgeId"].as_u64() {
                            proven_edges.insert(id, edge);
                        }
                    }
                }
                continue;
            }
            let mut nodes = vec![source];
            nodes.extend(&base_nodes);
            let mut edges = vec![edge_id];
            edges.extend(&base_edges);
            if let Some(existing) = reached.get_mut(&source) {
                // Multiple paths stay paths of the same dependent.
                if existing.nodes != nodes {
                    existing.alternate_count += 1;
                    if existing.alternates.len() < ALTERNATE_PATHS {
                        existing.alternates.push((nodes, edges));
                    }
                }
                for edge in view.edge_values(source, node) {
                    if let Some(id) = edge["edgeId"].as_u64() {
                        proven_edges.insert(id, edge);
                    }
                }
                continue;
            }
            if order.len() >= max_nodes {
                node_limited.insert(source);
                continue;
            }
            for edge in view.edge_values(source, node) {
                if let Some(id) = edge["edgeId"].as_u64() {
                    proven_edges.insert(id, edge);
                }
            }
            reached.insert(
                source,
                Reached { depth: depth + 1, nodes, edges, alternates: Vec::new(), alternate_count: 0 },
            );
            order.push(source);
            queue.push_back(source);
        }
    }
    // Sources a deadline left unexplored keep the counts a lower bound.
    if !queue.is_empty() {
        timed_out = true;
    }
    let edge_by_id = &proven_edges;
    let mut direct_files: HashSet<&str> = HashSet::new();
    for id in &order {
        if reached[id].depth == 1 {
            direct_files.insert(view.symbols[id].1.as_str());
        }
    }
    let mut items = Vec::new();
    let mut used_edges: Vec<u64> = Vec::new();
    let mut files: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for id in &order {
        let r = &reached[id];
        let path = &view.symbols[id].1;
        let next = r.nodes[1];
        let hop: Vec<Value> = view.edge_values(*id, next);
        let call_sites: Vec<Value> = hop
            .iter()
            .filter(|e| e["type"] == "Calls")
            .take(CALL_SITES)
            .map(|e| json!({"edgeId":e["edgeId"],"line":e["location"]["line"],"resolver":e["resolver"]}))
            .collect();
        let edge_types: Vec<Value> = r
            .edges
            .iter()
            .map(|e| edge_by_id.get(e).map_or(Value::Null, |edge| edge["type"].clone()))
            .collect();
        used_edges.extend(&r.edges);
        used_edges.extend(hop.iter().filter_map(|e| e["edgeId"].as_u64()).take(CALL_SITES));
        let alternates: Vec<Value> = r
            .alternates
            .iter()
            .map(|(nodes, edges)| {
                used_edges.extend(edges);
                json!({"nodeIds":nodes,"edgePath":edges})
            })
            .collect();
        let direct = r.depth == 1;
        let entry = files.entry(path.clone()).or_insert((usize::MAX, 0));
        entry.0 = entry.0.min(r.depth);
        entry.1 += 1;
        // the entry lists at most CALL_SITES sites; the exact number is declared
        let hop_calls = hop.iter().filter(|e| e["type"] == "Calls").count();
        items.push(json!({
            "nodeId": id,
            "classification": if direct {"direct"} else {"transitive"},
            "depth": r.depth,
            "path": r.nodes,
            "evidence": "static_dependency",
            "grade": "resolved_static",
            "direction": "incoming",
            "relation": hop.first().map_or(Value::Null, |e| e["type"].clone()),
            "level": if direct {"depends_statically"} else {"potentially_affected"},
            "target": r.nodes.last(),
            "edgePath": r.edges,
            "edgeTypes": edge_types,
            "callSites": call_sites,
            "file": path,
            "sameFileAsDirect": !direct && direct_files.contains(path.as_str()),
            "alternatePaths": alternates,
            "alternatePathCount": r.alternate_count,
        }));
        if hop_calls > CALL_SITES {
            items.last_mut().unwrap()["callSitesTotal"] = json!(hop_calls);
        }
    }
    let mut returned_edges = HashSet::new();
    let edges: Vec<Value> = used_edges
        .into_iter()
        .filter(|id| returned_edges.insert(*id))
        .filter_map(|id| edge_by_id.get(&id).cloned())
        .collect();
    let transitive_only = files.values().filter(|(depth, _)| *depth > 1).count();
    let file_items: Vec<Value> = files
        .iter()
        .map(|(path, (depth, count))| {
            json!({"path":path,"reach":if *depth == 1 {"direct"} else {"transitive_only"},"dependents":count,"minDepth":depth})
        })
        .collect();

    // Candidates: perimeter = targets and every expanded dependent.
    // hundreds of thousands of sites may be compatible with a common name, and a few are returned: the
    // places are ordered first, and only the returned ones become JSON.
    struct Place<'a> {
        target: NodeId,
        path: &'a str,
        line: Option<i64>,
        caller: NodeId,
        /// The edge of a legacy call, or the open site of the caller.
        evidence: Result<u64, usize>,
    }
    let mut places: Vec<Place> = Vec::new();
    let mut sites_of: HashMap<NodeId, Vec<&serde_json::value::RawValue>> = HashMap::new();
    let mut legacy_count = 0usize;
    let mut unresolved_count = 0usize;
    // name-compatible sites whose receiver is a proven external binding or builtin
    let mut external_sites = 0usize;
    let mut seen_edges = HashSet::new();
    let mut seen_sites = HashSet::new();
    for node in &expanded {
        let symbol = &view.symbols[node];
        for (caller, edge_id, line) in view.legacy_in.get(node).into_iter().flatten() {
            if !seen_edges.insert(*edge_id) {
                continue;
            }
            legacy_count += 1;
            places.push(Place { target: *node, path: &view.symbols[caller].1, line: *line, caller: *caller, evidence: Ok(*edge_id) });
        }
        let name = simple_name(&symbol.0.name);
        if name.is_empty() {
            continue;
        }
        // sites of the same case-insensitive language match without case
        let language = view.case_insensitive.get(node);
        let folded = language
            .and_then(|_| view.unresolved_by_folded_name.get(&name.to_ascii_lowercase()))
            .into_iter()
            .flatten()
            .filter(|(caller, _)| view.case_insensitive.get(caller) == language);
        for (caller, index) in view.unresolved_by_name.get(&name).into_iter().flatten().chain(folded) {
            if !view.symbols.contains_key(caller) { continue; }
            let Some(site) = sites_of.entry(*caller).or_insert_with(|| view.raw_sites(*caller)).get(*index) else {
                continue;
            };
            if !seen_sites.insert((*caller, *index, *node)) {
                continue;
            }
            let read: OpenSite = serde_json::from_str(site.get()).unwrap_or_default();
            if read.receiver_class.is_some_and(|class| class.get().starts_with('"')) {
                external_sites += 1;
                continue;
            }
            unresolved_count += 1;
            places.push(Place { target: *node, path: &view.symbols[caller].1, line: read.line.as_ref().and_then(Value::as_i64), caller: *caller, evidence: Err(*index) });
        }
    }
    let candidate_total = places.len();
    let candidate_limited = candidate_total.saturating_sub(max_candidates);
    // (at the same place in the order they were found)
    let numbered: Vec<(usize, Place)> = places.into_iter().enumerate().collect();
    let first = first_k(numbered, max_candidates, |a, b| {
        (a.1.target, a.1.path, a.1.line, a.1.caller, a.0).cmp(&(b.1.target, b.1.path, b.1.line, b.1.caller, b.0))
    });
    let candidates: Vec<Value> = first
        .into_iter()
        .map(|(_, p)| {
            let caller = &view.symbols[&p.caller];
            match p.evidence {
                Ok(edge) => json!({"grade":"candidate","reason":"legacy_call_evidence","target":p.target,
                    "callerNodeId":p.caller,"callerQualifiedName":caller.2,"path":caller.1,"line":p.line,"edgeId":edge}),
                Err(index) => {
                    let site: Value = sites_of[&p.caller].get(index).and_then(|raw| serde_json::from_str(raw.get()).ok()).unwrap_or_default();
                    json!({"grade":"unresolved","reason":"unresolved_call_site_name_compatible","target":p.target,
                        "callerNodeId":p.caller,"callerQualifiedName":caller.2,"path":caller.1,
                        "line":site.get("line"),"callee":site.get("callee"),"callSiteId":site.get("callSiteId")})
                }
            }
        })
        .collect();

    let truncated = !depth_boundary.is_empty() || !node_limited.is_empty() || hub_omitted > 0 || timed_out;
    let quality = if truncated { "lower_bound" } else { "exact" };
    let _ = max_candidates;
    let mut omissions = Vec::new();
    let mut reasons = Vec::new();
    for (reason, count) in [
        ("impact_depth", Some(depth_boundary.len())),
        ("impact_node_limit", Some(node_limited.len())),
        ("impact_hub_cap", Some(hub_omitted)),
        ("impact_candidate_limit", Some(candidate_limited)),
        ("impact_unresolved", Some(unresolved_count)),
        ("impact_legacy_call_evidence", Some(legacy_count)),
        ("timeout", timed_out.then_some(0)),
    ] {
        if let Some(count) = count.filter(|c| *c > 0 || reason == "timeout") {
            reasons.push(reason);
            omissions.push(json!({"reason":reason,"count":if reason == "timeout" {Value::Null} else {json!(count)}}));
        }
    }
    let complete = reasons.is_empty();
    let call_sites = edge_by_id.values().filter(|e| e["type"] == "Calls").count();
    let direct = order.iter().filter(|id| reached[id].depth == 1).count();
    // Compact by design: it is envelope and must fit next to the core at maxBytes 4096.
    // Proven counts share one quality; candidate and unresolved counts are always exact.
    let summary = json!({
        "version": crate::domain::evidence::IMPACT_EVIDENCE_VERSION,
        "targets": targets,
        "result": if !items.is_empty() {"non_empty"} else if complete {"empty_complete"} else {"empty_partial"},
        "staticCompleteness": if complete {"complete"} else {"partial"},
        "partialReasons": reasons,
        "counts": {
            "symbols": order.len(), "direct": direct, "transitive": order.len() - direct,
            "edges": proven_edges.len(), "callSites": call_sites, "files": files.len(),
            "transitiveOnlyFiles": transitive_only, "candidates": legacy_count,
            "unresolvedSites": unresolved_count, "externalSites": external_sites, "crossProject": null,
        },
        "countQuality": quality,
        "countsScope": "traversal_before_budget",
        // Replaced by the assembler with the entries actually returned.
        "returned": {"impact":usize::MAX,"impactCandidates":usize::MAX,"impactFiles":usize::MAX},
        "recommendedVerification": if complete {Value::Null} else {json!("local_text_ast_or_language_server_then_tests")},
    });
    ImpactOutcome { items, candidates, files: file_items, edges, nodes: order, summary, omissions }
}

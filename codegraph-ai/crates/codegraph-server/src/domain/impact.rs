// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Reworks impact analysis: classifies edges by strength, adds
//   options, candidate and unverified-impact paging, closure and decorator handling, and unresolved-call lookups;
//   extends tests.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Impact analysis — transport-agnostic.
//!
//! Extracts analyze_impact from MCP server.

use crate::ai_query::QueryEngine;
use crate::domain::node_props;
use codegraph::{
    CodeGraph, Direction, EdgeType, NamespacedBackend, NodeId, RocksDBBackend, StorageBackend,
};
use serde::Serialize;
use crate::domain::lookup::{open_calls_to, Lookup};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use tokio::sync::RwLock;

// ============================================================
// Response Types
// ============================================================

/// A symbol directly impacted by a change: one entry per dependent identity, with every
/// incoming consumer edge it holds.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ImpactedSymbol {
    pub node_id: String,
    pub name: String,
    pub depth: u32,
    /// Semantic impact type of the strongest edge: "caller", "reference", "subclass",
    /// "implementation", "importer", "instantiation", "runtime_caller".
    pub impact_type: String,
    /// File path on disk (empty string if unknown).
    pub path: String,
    pub line_start: u32,
    pub line_end: u32,
    pub col_start: u32,
    pub col_end: u32,
    /// "breaking" (= requires update, proven) | "warning" | "info". Never a runtime claim.
    pub severity: String,
    /// Whether the impacted symbol is a test function or lives in a test file.
    pub is_test: bool,
    /// Raw edge type string of the strongest edge (e.g. "Calls", "References").
    pub edge_type_str: String,
    /// "requires_update" | "depends_statically" | "potentially_affected".
    pub impact_level: String,
    /// "resolved_static" | "legacy_unverified" | "heuristic".
    pub grade: String,
    pub edge_ids: Vec<String>,
    pub edge_types: Vec<String>,
    /// Call sites of the Calls edges (line from resolver evidence; null when unknown).
    pub call_sites: Vec<serde_json::Value>,
    /// why a `heuristic` dependent without consumer edges of its own is listed: "closure_container"
    /// or "decorated_function". Absent for edge dependents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basis: Option<String>,
    /// the closure (container) or the importing file (decorated function) the heuristic relies on.
    #[serde(rename = "viaNodeId", skip_serializing_if = "Option::is_none")]
    pub via_node_id: Option<String>,
}

/// a dependent one level beyond an unresolved candidate. Never proven, never counted in
/// `impacted`/`indirect_impacted`, `counts.direct_*` or `breaking_changes`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct UnverifiedImpactItem {
    pub node_id: String,
    pub name: String,
    pub path: String,
    /// 2 from a candidate of the analyzed symbol, 3 from a candidate of a direct dependent.
    pub depth: u32,
    /// Always "unverified".
    pub grade: String,
    /// Always "potentially_affected".
    pub impact_level: String,
    /// "consumer_edge" (an edge into the candidate caller) or "unresolved_name_compatible" (a site naming it).
    pub relation: String,
    /// The candidate caller (holder of the unresolved site) this item depends on.
    pub via_candidate_caller_id: String,
    /// The perimeter node the candidate site names.
    pub via_candidate_target_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
}

/// the window of `unresolved_candidates` returned; the window of
/// `unverifiedImpacted` and the placement of the heuristic direct dependents.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ImpactOptions {
    pub candidate_offset: usize,
    pub candidate_limit: usize,
    pub unverified_offset: usize,
    pub unverified_limit: usize,
    /// Version 1 layout: heuristic direct dependents also in `impacted`.
    pub heuristic_in_impacted: bool,
}

impl Default for ImpactOptions {
    fn default() -> Self {
        Self {
            candidate_offset: 0,
            candidate_limit: MAX_CANDIDATES,
            unverified_offset: 0,
            unverified_limit: MAX_UNVERIFIED,
            heuristic_in_impacted: false,
        }
    }
}

/// An indirect impact item (reached transitively from direct impacts over consumer edges).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct IndirectImpactItem {
    pub node_id: String,
    pub path: String,
    /// File chain [direct dependent file, this file] (legacy display field).
    pub via_path: Vec<String>,
    pub severity: String,
    pub name: String,
    /// Distance from the changed symbol (2 or 3).
    pub depth: u32,
    /// Node chain from this item to the changed symbol.
    pub via_node_ids: Vec<String>,
    /// One edge id per hop of `via_node_ids`.
    pub via_edge_ids: Vec<String>,
    pub impact_level: String,
    pub grade: String,
    /// The item lives in a file that already holds a direct dependent (kept, not dropped).
    pub same_file_as_direct: bool,
}

/// A consumer of the changed symbol found in another indexed project.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CrossProjectImpact {
    pub project: String,
    /// Name of the consuming function/symbol in the other project.
    pub symbol_name: String,
    pub path: String,
    pub line_start: u32,
    /// How the symbol is consumed: "caller", "includer", "type_reference".
    pub impact_type: String,
    /// Signature of the consuming function (if available).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// "warning": found by name match only, never proven.
    pub severity: String,
}

/// Structure around the changed symbol (Contains/Defines): never a consumer, never breaking.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct StructuralRelation {
    pub node_id: String,
    pub name: String,
    pub path: String,
    pub edge_type: String,
}

/// Result of `analyze_impact`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ImpactResult {
    pub symbol_id: String,
    pub symbol_name: String,
    pub change_type: String,
    /// Direct impacts: one per dependent identity over incoming consumer edges (depth = 1);
    /// grades `resolved_static` and `legacy_unverified` only, unless `heuristic_in_impacted` (version 1 layout).
    pub impacted: Vec<ImpactedSymbol>,
    /// direct dependents of grade `heuristic`.
    #[serde(rename = "heuristicImpacted")]
    pub heuristic_impacted: Vec<ImpactedSymbol>,
    /// `{version, heuristicPlacement}` of this response.
    #[serde(rename = "impactContract")]
    pub impact_contract: serde_json::Value,
    /// Indirect impacts (two more levels over consumer edges), same-file ones included.
    pub indirect_impacted: Vec<IndirectImpactItem>,
    /// Consumers in other indexed projects (name match heuristic; absent when isolated).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cross_project_impacts: Vec<CrossProjectImpact>,
    pub total_impacted: usize,
    /// Unique direct dependents (all grades); `counts` splits proven from unverified.
    pub direct_impacted: usize,
    /// Heuristic (see `risk_basis`), not a proof of compatibility.
    pub risk_level: String,
    /// Unique files of direct and indirect dependents (transitive-only files included).
    pub files_affected: usize,
    /// Dependents whose update is proven required (rename/delete over resolved edges).
    pub breaking_changes: usize,
    pub warnings: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_fallback: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_message: Option<String>,
    pub files_affected_direct: usize,
    pub files: Vec<serde_json::Value>,
    pub structural_relations: Vec<StructuralRelation>,
    pub counts: serde_json::Value,
    pub completeness: serde_json::Value,
    pub unresolved_candidates: Vec<serde_json::Value>,
    /// every file holding a candidate site (complete, never paged), sorted by path.
    #[serde(rename = "unresolvedCandidateFiles")]
    pub unresolved_candidate_files: Vec<serde_json::Value>,
    /// offset/limit/returned/total/truncated/hasMore of `unresolved_candidates`.
    #[serde(rename = "unresolvedCandidatesPage")]
    pub unresolved_candidates_page: serde_json::Value,
    /// one level beyond the unresolved candidates, grade `unverified`.
    #[serde(rename = "unverifiedImpacted")]
    pub unverified_impacted: Vec<UnverifiedImpactItem>,
    /// offset/limit/returned/total/truncated/hasMore/order of `unverifiedImpacted`.
    #[serde(rename = "unverifiedImpactedPage")]
    pub unverified_impacted_page: serde_json::Value,
    pub risk_basis: serde_json::Value,
    pub conclusions: serde_json::Value,
    pub cross_project: serde_json::Value,
}

// ============================================================
// Domain Function
// ============================================================

/// At most this many indirect items and unresolved candidates per response.
const MAX_INDIRECT: usize = 2000;
pub(crate) const MAX_CANDIDATES: usize = 50;
/// largest page of unresolved candidates a caller may ask for.
pub(crate) const MAX_CANDIDATE_PAGE: usize = 500;
/// at most this many unverified items per response (per page).
pub(crate) const MAX_UNVERIFIED: usize = 2000;

#[derive(Clone, Copy, PartialEq)]
enum EdgeClass {
    /// Contains/Defines: structure, not consumption.
    Structural,
    /// Calls with resolver evidence 1, or a declaration edge (References/Extends/...).
    Proven,
    /// Calls without resolver evidence 1: kept as potentially affected.
    Legacy,
    /// RuntimeCalls (HTTP client to route heuristics).
    Heuristic,
}

fn classify(edge: &codegraph::Edge) -> EdgeClass {
    match edge.edge_type {
        EdgeType::Contains | EdgeType::Defines => EdgeClass::Structural,
        EdgeType::RuntimeCalls => EdgeClass::Heuristic,
        EdgeType::Calls if edge.properties.get_int("resolver_evidence_version") != Some(1) => EdgeClass::Legacy,
        _ => EdgeClass::Proven,
    }
}

fn impact_type(edge_type: EdgeType) -> &'static str {
    match edge_type {
        EdgeType::Calls | EdgeType::Invokes => "caller",
        EdgeType::Extends => "subclass",
        EdgeType::Implements => "implementation",
        EdgeType::Imports | EdgeType::ImportsFrom => "importer",
        EdgeType::Instantiates => "instantiation",
        EdgeType::RuntimeCalls => "runtime_caller",
        _ => "reference",
    }
}

fn grade_name(class: EdgeClass) -> &'static str {
    match class {
        EdgeClass::Proven => "resolved_static",
        EdgeClass::Legacy => "legacy_unverified",
        _ => "heuristic",
    }
}

/// Incoming consumer edges of `target`, grouped per source, best class first.
fn consumers(g: &CodeGraph, target: NodeId) -> Vec<(NodeId, Vec<(codegraph::EdgeId, EdgeClass)>)> {
    let mut sources = g.get_neighbors(target, Direction::Incoming).unwrap_or_default();
    sources.sort_unstable();
    sources.dedup();
    let mut out = Vec::new();
    for source in sources {
        let mut edges: Vec<(codegraph::EdgeId, EdgeClass)> = g
            .get_edges_between(source, target)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|id| g.get_edge(id).ok().map(|e| (id, classify(e))))
            .filter(|(_, class)| *class != EdgeClass::Structural)
            .collect();
        if edges.is_empty() {
            continue;
        }
        edges.sort_by_key(|(id, class)| (*class as u8, *id));
        out.push((source, edges));
    }
    out
}

/// same simple name as callers (`/` too, `<…>` removed; `->`, `\`).
fn simple_name(name: &str) -> String {
    node_props::simple_callee_name(name)
}

/// an anonymous closure segment `callback@LINE:COL` (any `word@digits:digits`).
fn is_anonymous_segment(segment: &str) -> bool {
    let Some((word, position)) = segment.split_once('@') else {
        return false;
    };
    let Some((line, column)) = position.split_once(':') else {
        return false;
    };
    !word.is_empty()
        && word.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !line.is_empty()
        && line.bytes().all(|b| b.is_ascii_digit())
        && !column.is_empty()
        && column.bytes().all(|b| b.is_ascii_digit())
}

fn is_closure_name(name: &str) -> bool {
    name.rsplit("::").next().is_some_and(is_anonymous_segment)
}

/// nearest named Function containing the closure `id`: up the incoming Contains/Defines
/// edges from Functions (through anonymous ones), else the only Function of the same file named by the closure's
/// prefix without its anonymous segments (`X::callback@…` → `X`). None for a closure of module scope.
/// a TypeScript/JavaScript callback with a property name that no resolved `Calls` edge
/// enters (`QueryEngine::is_uncalled_script_callback`) is a closure too; its container comes only from the edges.
fn closure_container(g: &CodeGraph, id: NodeId) -> Option<NodeId> {
    let node = g.get_node(id).ok()?;
    let is_closure = |id: NodeId, n: &codegraph::Node| {
        is_closure_name(node_props::name(n)) || QueryEngine::is_owned_callback(g, id, n)
    };
    if node.node_type != codegraph::NodeType::Function || !is_closure(id, node) {
        return None;
    }
    let mut current = id;
    let mut seen = HashSet::from([id]);
    'up: loop {
        let mut parents = g.get_neighbors(current, Direction::Incoming).unwrap_or_default();
        parents.sort_unstable();
        parents.dedup();
        for parent in parents {
            let structural = g.get_edges_between(parent, current).unwrap_or_default().into_iter().any(|e| {
                g.get_edge(e).is_ok_and(|e| matches!(e.edge_type, EdgeType::Contains | EdgeType::Defines))
            });
            let Ok(parent_node) = g.get_node(parent) else { continue };
            if !structural || parent_node.node_type != codegraph::NodeType::Function || !seen.insert(parent) {
                continue;
            }
            if !is_closure(parent, parent_node) {
                return Some(parent);
            }
            current = parent;
            continue 'up;
        }
        break;
    }
    let name = node_props::name(node);
    if !is_closure_name(name) {
        return None;
    }
    let mut segments: Vec<&str> = name.split("::").collect();
    while segments.last().is_some_and(|s| is_anonymous_segment(s)) {
        segments.pop();
    }
    if segments.is_empty() {
        return None;
    }
    let prefix = segments.join("::");
    let path = node_props::path(node);
    let found: Vec<NodeId> = Lookup::of(g)
        .in_file(path)
        .iter()
        .copied()
        .filter(|other| {
            *other != id
                && g.get_node(*other).is_ok_and(|n| n.node_type == codegraph::NodeType::Function && node_props::name(n) == prefix)
        })
        .collect();
    // an ambiguous prefix (two homonymous Functions in the file) is not guessed
    (found.len() == 1).then(|| found[0])
}

/// Functions of the symbol's language decorated with it, with the file-side node whose
/// consumer edge binds the decorator name in that file (None when the decorator is defined in the same file). A
/// decorated function of a file that neither defines nor consumes the symbol (or its file) is a homonym: not listed.
fn decorated_functions(g: &CodeGraph, target: NodeId) -> Vec<(NodeId, Option<NodeId>)> {
    let Ok(target_node) = g.get_node(target) else { return Vec::new() };
    let name = simple_name(node_props::name(target_node));
    if name.is_empty() {
        return Vec::new();
    }
    let target_path = node_props::path(target_node).to_owned();
    let language = node_props::language(target_node).to_owned();
    // files consuming the symbol, or its file node, over a non-structural edge (import, call, reference)
    let mut bound: HashMap<String, NodeId> = HashMap::new();
    let lookup = Lookup::of(g);
    let decorated = lookup.decorated(&name);
    if decorated.is_empty() {
        return Vec::new();
    }
    let target_files: Vec<NodeId> = lookup
        .in_file(&target_path)
        .iter()
        .copied()
        .filter(|id| g.get_node(*id).is_ok_and(|n| n.node_type == codegraph::NodeType::CodeFile))
        .collect();
    for consumed in std::iter::once(target).chain(target_files) {
        for (source, _) in consumers(g, consumed) {
            if let Ok(source_node) = g.get_node(source) {
                let entry = bound.entry(node_props::path(source_node).to_owned()).or_insert(source);
                *entry = (*entry).min(source);
            }
        }
    }
    let mut out = Vec::new();
    for &id in decorated {
        let Ok(node) = g.get_node(id) else { continue };
        if id == target || node_props::language(node) != language {
            continue;
        }
        let path = node_props::path(node);
        if path == target_path {
            out.push((id, None));
        } else if let Some(via) = bound.get(path) {
            out.push((id, Some(*via)));
        }
    }
    out.sort_unstable();
    out
}

/// A `heuristic` direct dependent without consumer edges of its own (closure container, decorated function).
fn heuristic_symbol(node_id: NodeId, node: &codegraph::Node, basis: &str, via: Option<NodeId>) -> ImpactedSymbol {
    ImpactedSymbol {
        node_id: node_id.to_string(),
        name: node_props::name(node).to_string(),
        depth: 1,
        impact_type: if basis == "decorated_function" { "decorated" } else { "enclosing_declaration" }.to_string(),
        path: node_props::path(node).to_string(),
        line_start: node_props::line_start(node),
        line_end: node_props::line_end(node),
        col_start: node_props::col_start_from_props(&node.properties),
        col_end: node_props::col_end_from_props(&node.properties),
        severity: "warning".to_string(),
        is_test: crate::domain::unused_code::is_test_node(node),
        edge_type_str: String::new(),
        impact_level: "potentially_affected".to_string(),
        grade: "heuristic".to_string(),
        edge_ids: Vec::new(),
        edge_types: Vec::new(),
        call_sites: Vec::new(),
        basis: Some(basis.to_string()),
        via_node_id: via.map(|v| v.to_string()),
    }
}

/// Analyze the blast radius of a change to a symbol.
///
/// `change_type` is one of: "modify" | "delete" | "rename"
///
/// direct impact = one entry per dependent over incoming consumer edges (Contains and
/// Defines are structure, reported apart); indirect impact = two more levels over consumer
/// edges, same-file dependents included; counts, completeness and the heuristic risk basis are
/// explicit. Static analysis never claims runtime breakage.
pub(crate) async fn analyze_impact(
    graph: &RwLock<CodeGraph>,
    query_engine: &QueryEngine,
    start_node: NodeId,
    change_type: &str,
    used_fallback: bool,
    requested_line: Option<u32>,
    current_project_slug: Option<&str>,
) -> ImpactResult {
    analyze_impact_with(
        graph,
        query_engine,
        start_node,
        change_type,
        used_fallback,
        requested_line,
        current_project_slug,
        ImpactOptions::default(),
    )
    .await
}

/// [`analyze_impact`] with the window of unresolved candidates.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn analyze_impact_with(
    graph: &RwLock<CodeGraph>,
    query_engine: &QueryEngine,
    start_node: NodeId,
    change_type: &str,
    used_fallback: bool,
    requested_line: Option<u32>,
    current_project_slug: Option<&str>,
    options: ImpactOptions,
) -> ImpactResult {
    let symbol_name = {
        let g = graph.read().await;
        g.get_node(start_node)
            .ok()
            .map(|n| node_props::name(n).to_string())
            .unwrap_or_default()
    };

    // Use query_engine for risk assessment (callers to depth 3, calls edges only)
    let all_callers = query_engine.get_callers(start_node, 3).await;

    let mut impacted: Vec<ImpactedSymbol> = Vec::new();
    let mut structural_relations = Vec::new();
    let mut indirect_impacted: Vec<IndirectImpactItem> = Vec::new();
    let mut direct_files: BTreeSet<String> = BTreeSet::new();
    let mut indirect_files: BTreeSet<String> = BTreeSet::new();
    let mut edge_total: HashSet<codegraph::EdgeId> = HashSet::new();
    let mut call_site_total = 0usize;
    let mut legacy_edges = 0usize;
    let mut boundary: HashSet<NodeId> = HashSet::new();
    let mut indirect_truncated = false;
    let mut perimeter: Vec<NodeId> = vec![start_node];
    let structural_change = matches!(change_type, "rename" | "delete");
    {
        let g = graph.read().await;
        if let Ok(neighbors) = g.get_neighbors(start_node, Direction::Incoming) {
            let mut neighbors = neighbors;
            neighbors.sort_unstable();
            neighbors.dedup();
            for source in neighbors {
                for edge_id in g.get_edges_between(source, start_node).unwrap_or_default() {
                    if let (Ok(edge), Ok(node)) = (g.get_edge(edge_id), g.get_node(source)) {
                        if classify(edge) == EdgeClass::Structural {
                            structural_relations.push(StructuralRelation {
                                node_id: source.to_string(),
                                name: node_props::name(node).to_string(),
                                path: node_props::path(node).to_string(),
                                edge_type: format!("{:?}", edge.edge_type),
                            });
                        }
                    }
                }
            }
        }
        for (source, edges) in consumers(&g, start_node) {
            let Ok(node) = g.get_node(source) else {
                continue;
            };
            let (best_id, best_class) = edges[0];
            let best = g.get_edge(best_id).ok();
            let proven = best_class == EdgeClass::Proven;
            let impact_level = match (proven, structural_change) {
                (true, true) => "requires_update",
                (true, false) => "depends_statically",
                _ => "potentially_affected",
            };
            let severity = match (impact_level, change_type) {
                ("requires_update", _) => "breaking",
                (_, "delete" | "rename" | "modify") => "warning",
                _ => "info",
            };
            let mut call_sites = Vec::new();
            for (id, class) in &edges {
                edge_total.insert(*id);
                if *class == EdgeClass::Legacy {
                    legacy_edges += 1;
                }
                if let Ok(edge) = g.get_edge(*id) {
                    if edge.edge_type == EdgeType::Calls {
                        call_site_total += 1;
                        call_sites.push(serde_json::json!({"edge_id":id.to_string(),
                            "line":edge.properties.get_int("call_site_line"),"grade":grade_name(*class)}));
                    }
                }
            }
            let path = node_props::path(node).to_string();
            direct_files.insert(path.clone());
            perimeter.push(source);
            impacted.push(ImpactedSymbol {
                node_id: source.to_string(),
                name: node_props::name(node).to_string(),
                depth: 1,
                impact_type: best.map_or("reference", |e| impact_type(e.edge_type)).to_string(),
                path,
                line_start: node_props::line_start(node),
                line_end: node_props::line_end(node),
                col_start: node_props::col_start_from_props(&node.properties),
                col_end: node_props::col_end_from_props(&node.properties),
                severity: severity.to_string(),
                is_test: crate::domain::unused_code::is_test_node(node),
                edge_type_str: best.map_or_else(String::new, |e| format!("{:?}", e.edge_type)),
                impact_level: impact_level.to_string(),
                grade: grade_name(best_class).to_string(),
                edge_ids: edges.iter().map(|(id, _)| id.to_string()).collect(),
                edge_types: edges
                    .iter()
                    .filter_map(|(id, _)| g.get_edge(*id).ok().map(|e| format!("{:?}", e.edge_type)))
                    .collect(),
                call_sites,
                basis: None,
                via_node_id: None,
            });
        }

        // heuristic direct dependents without consumer edges
        // of their own, after the edge dependents (whose order and content stay unchanged).
        let mut heuristic_direct: Vec<(NodeId, &str, Option<NodeId>)> = Vec::new();
        let mut direct_set: HashSet<NodeId> = impacted.iter().filter_map(|i| i.node_id.parse().ok()).collect();
        direct_set.insert(start_node);
        for item in &impacted {
            let Ok(id) = item.node_id.parse::<NodeId>() else { continue };
            if let Some(container) = closure_container(&g, id) {
                if direct_set.insert(container) {
                    heuristic_direct.push((container, "closure_container", Some(id)));
                }
            }
        }
        for (decorated, file) in decorated_functions(&g, start_node) {
            if direct_set.insert(decorated) {
                heuristic_direct.push((decorated, "decorated_function", file));
            }
        }
        for (id, basis, via) in heuristic_direct {
            let Ok(node) = g.get_node(id) else { continue };
            let item = heuristic_symbol(id, node, basis, via);
            direct_files.insert(item.path.clone());
            perimeter.push(id);
            impacted.push(item);
        }

        // Indirect: two more levels over consumer edges, visited per identity.
        let mut visited: HashSet<NodeId> = HashSet::from([start_node]);
        // (node, depth, chain, edge chain, proven, heuristic, direct path); heuristic hops carry no edge
        let mut queue: VecDeque<(NodeId, u32, Vec<NodeId>, Vec<codegraph::EdgeId>, bool, bool, String)> = VecDeque::new();
        for item in &impacted {
            let id: NodeId = item.node_id.parse().unwrap_or_default();
            visited.insert(id);
            let edges: Vec<codegraph::EdgeId> = item.edge_ids.first().and_then(|e| e.parse().ok()).into_iter().collect();
            queue.push_back((id, 1, vec![id, start_node], edges, item.grade == "resolved_static",
                item.grade == "heuristic", item.path.clone()));
        }
        while let Some((node_id, depth, chain, edge_chain, proven, heuristic, direct_path)) = queue.pop_front() {
            let sources = consumers(&g, node_id);
            if depth >= 3 {
                boundary.extend(sources.iter().map(|(s, _)| *s).filter(|s| !visited.contains(s)));
                continue;
            }
            perimeter.push(node_id);
            for (source, edges) in sources {
                if !visited.insert(source) {
                    continue;
                }
                if indirect_impacted.len() >= MAX_INDIRECT {
                    indirect_truncated = true;
                    break;
                }
                let Ok(node) = g.get_node(source) else {
                    continue;
                };
                let (edge_id, class) = edges[0];
                let path = node_props::path(node).to_string();
                let mut via = vec![source];
                via.extend(&chain);
                let mut via_edges = vec![edge_id];
                via_edges.extend(&edge_chain);
                let path_proven = proven && class == EdgeClass::Proven;
                indirect_files.insert(path.clone());
                indirect_impacted.push(IndirectImpactItem {
                    node_id: source.to_string(),
                    path: path.clone(),
                    via_path: vec![direct_path.clone(), path.clone()],
                    severity: "warning".to_string(),
                    name: node_props::name(node).to_string(),
                    depth: depth + 1,
                    via_node_ids: via.iter().map(|id| id.to_string()).collect(),
                    via_edge_ids: via_edges.iter().map(|id| id.to_string()).collect(),
                    impact_level: "potentially_affected".to_string(),
                    grade: if heuristic { "heuristic" } else if path_proven { "resolved_static" } else { "legacy_unverified" }
                        .to_string(),
                    same_file_as_direct: direct_files.contains(&path),
                });
                // the nearest named container of an indirect closure, same depth, heuristic
                let container = closure_container(&g, source).filter(|c| !visited.contains(c));
                queue.push_back((source, depth + 1, via.clone(), via_edges.clone(), path_proven, heuristic, direct_path.clone()));
                if let Some(container) = container {
                    let Ok(container_node) = g.get_node(container) else { continue };
                    if indirect_impacted.len() >= MAX_INDIRECT {
                        indirect_truncated = true;
                        break;
                    }
                    visited.insert(container);
                    let container_path = node_props::path(container_node).to_string();
                    let mut container_via = vec![container];
                    container_via.extend(&via);
                    indirect_files.insert(container_path.clone());
                    indirect_impacted.push(IndirectImpactItem {
                        node_id: container.to_string(),
                        path: container_path.clone(),
                        via_path: vec![direct_path.clone(), container_path.clone()],
                        severity: "warning".to_string(),
                        name: node_props::name(container_node).to_string(),
                        depth: depth + 1,
                        via_node_ids: container_via.iter().map(|id| id.to_string()).collect(),
                        via_edge_ids: via_edges.iter().map(|id| id.to_string()).collect(),
                        impact_level: "potentially_affected".to_string(),
                        grade: "heuristic".to_string(),
                        same_file_as_direct: direct_files.contains(&container_path),
                    });
                    queue.push_back((container, depth + 1, container_via, via_edges, false, true, direct_path.clone()));
                }
            }
        }
    }

    // Bounded diagnosis: unresolved call sites whose callee name is compatible with a node whose
    // dependents were enumerated. They are not callers the system knows.
    let mut unresolved_candidates = Vec::new();
    let mut unresolved_total = 0usize;
    // every candidate is collected, then ordered (analyzed symbol first, then its direct dependents,
    // then the indirect ones; path; line; caller) and only then bounded, so the selection never depends on the
    // internal node ids of one particular index build.
    let direct_ids: HashSet<NodeId> = impacted.iter().filter_map(|i| i.node_id.parse().ok()).collect();
    let returns = query_engine.candidate_returns();
    let mut all_candidates: Vec<(u8, String, i64, String, serde_json::Value)> = Vec::new();
    let unresolved_candidate_files: Vec<serde_json::Value>;
    let candidate_limit = options.candidate_limit.min(MAX_CANDIDATE_PAGE);
    let candidate_offset = options.candidate_offset;
    let mut unverified_impacted: Vec<UnverifiedImpactItem> = Vec::new();
    let mut unverified_truncated = false;
    {
        let g = graph.read().await;
        let mut names: HashMap<String, Vec<NodeId>> = HashMap::new();
        // perimeter nodes of a case-insensitive language, by lowercase simple name
        let mut folded: HashMap<String, Vec<(NodeId, String)>> = HashMap::new();
        for id in &perimeter {
            if let Ok(node) = g.get_node(*id) {
                let name = simple_name(node_props::name(node));
                // a node is in the perimeter once as a dependent and once as a traversal start; each
                // compatible site counts once per distinct target
                if !name.is_empty() && !names.get(&name).is_some_and(|ids| ids.contains(id)) {
                    let language = node_props::language(node);
                    if node_props::is_case_insensitive_language(language) {
                        folded.entry(name.to_ascii_lowercase()).or_default().push((*id, language.to_owned()));
                    }
                    names.entry(name).or_default().push(*id);
                }
            }
        }
        // the candidate sites the expansion may start from (rank ≤ 1, no proven
        // external/builtin receiver, same language as the target): (holder, target, simple name)
        let mut expandable: Vec<(NodeId, NodeId, String)> = Vec::new();
        // only the nodes with an open call or type use of one of these names
        let lookup = Lookup::of(&g);
        let mut open: Vec<NodeId> = lookup.open_callers(names.keys().map(String::as_str), !folded.is_empty());
        open.extend(names.keys().flat_map(|name| lookup.open_type_users(name)));
        open.sort_unstable();
        open.dedup();
        for (id, node) in open.into_iter().filter_map(|id| Some((id, g.get_node(id).ok()?))) {
            // type uses whose declaration is not proven are candidates of a type node of the
            // same language with that name (never proven impact, never an expansion start)
            if let Some(sites) = node.properties.get_string("unresolved_reference_sites")
                .and_then(|raw| serde_json::from_str::<Vec<serde_json::Value>>(raw).ok())
            {
                let language = node_props::language(node);
                for site in sites.iter().filter(|s| s.get("kind").and_then(|k| k.as_str()) == Some("type")) {
                    let referenced = site.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    for target in names.get(referenced).into_iter().flatten() {
                        let is_type = g.get_node(*target).is_ok_and(|t| {
                            matches!(t.node_type, codegraph::NodeType::Type | codegraph::NodeType::Class | codegraph::NodeType::Interface)
                                && node_props::language(t) == language
                        });
                        if !is_type {
                            continue;
                        }
                        unresolved_total += 1;
                        let rank = if *target == start_node { 0 } else if direct_ids.contains(target) { 1 } else { 2 };
                        let line = site.get("line").and_then(|v| v.as_i64()).unwrap_or(0);
                        all_candidates.push((rank, node_props::path(node).to_string(), line, id.to_string(), serde_json::json!({
                            "grade":"unresolved","reason":"unresolved_reference_site_name_compatible","kind":"type",
                            "target_id":target.to_string(),"caller_id":id.to_string(),
                            "caller":node_props::name(node),"path":node_props::path(node),
                            "callee":referenced,"line":site.get("line"),
                            "target":if rank == 0 {"analyzed_symbol"} else if rank == 1 {"direct_dependent"} else {"indirect_dependent"},
                        })));
                    }
                }
            }
            let language = node_props::language(node);
            let fold = node_props::is_case_insensitive_language(language);
            let sites = open_calls_to(node, |callee| {
                let simple = simple_name(callee);
                names.contains_key(&simple) || (fold && folded.contains_key(&simple.to_ascii_lowercase()))
            });
            for site in sites {
                let callee = site.get("callee").and_then(|v| v.as_str()).unwrap_or("");
                let simple = simple_name(callee);
                let mut targets: Vec<NodeId> = names.get(&simple).cloned().unwrap_or_default();
                if fold {
                    for (target, target_language) in folded.get(&simple.to_ascii_lowercase()).into_iter().flatten() {
                        if target_language == language && !targets.contains(target) {
                            targets.push(*target);
                        }
                    }
                }
                for target in targets {
                    unresolved_total += 1;
                    let rank = if target == start_node { 0 } else if direct_ids.contains(&target) { 1 } else { 2 };
                    let line = site.get("line").and_then(|v| v.as_i64()).unwrap_or(0);
                    if rank <= 1
                        && g.get_node(target).is_ok_and(|t| node_props::language(t) == language
                            && !crate::domain::candidate::external_for(&site, node, t))
                    {
                        expandable.push((id, target, simple.clone()));
                    }
                    all_candidates.push((rank, node_props::path(node).to_string(), line, id.to_string(), serde_json::json!({
                        "grade":"unresolved","reason":"unresolved_call_site_name_compatible",
                        "target_id":target.to_string(),"caller_id":id.to_string(),
                        "caller":node_props::name(node),"path":node_props::path(node),
                        "callee":callee,"line":site.get("line"),
                        "target":if rank == 0 {"analyzed_symbol"} else if rank == 1 {"direct_dependent"} else {"indirect_dependent"},
                    })));
                    if let (Some(last), Ok(t)) = (all_candidates.last_mut(), g.get_node(target)) {
                        crate::domain::candidate::annotate(&mut last.4, node, t, &site, &returns);
                    }
                }
            }
        }
        // Preserve the full perimeter and evidence grade. Surface local candidates
        // before unrelated homonyms; never upgrade a candidate to a proven edge.
        let focus = g.get_node(start_node).ok();
        let focus_path = focus.map(node_props::path).unwrap_or("");
        let focus_language = focus.map(node_props::language).unwrap_or("");
        let local = |path: &str, id: &str| {
            if !focus_path.is_empty() && path == focus_path { return 0; }
            if !focus_language.is_empty() && id.parse::<NodeId>().ok().and_then(|id| g.get_node(id).ok())
                .is_some_and(|node| node_props::language(node) == focus_language) { return 1; }
            2
        };
        all_candidates.sort_by_cached_key(|a| (a.0, crate::domain::candidate::priority(&a.4) >= 7, local(&a.1, &a.3), crate::domain::candidate::priority(&a.4), a.1.clone(), a.2, a.3.clone()));
        // every candidate file, whatever the page
        let mut by_file: std::collections::BTreeMap<&str, (usize, u8)> = std::collections::BTreeMap::new();
        for (rank, path, ..) in &all_candidates {
            let entry = by_file.entry(path.as_str()).or_insert((0, *rank));
            entry.0 += 1;
            entry.1 = entry.1.min(*rank);
        }
        unresolved_candidate_files = by_file
            .into_iter()
            .map(|(path, (sites, rank))| serde_json::json!({"path":path,"sites":sites,
                "nearestTarget":if rank == 0 {"analyzed_symbol"} else if rank == 1 {"direct_dependent"} else {"indirect_dependent"}}))
            .collect();
        unresolved_candidates = all_candidates
            .iter()
            .skip(candidate_offset)
            .take(candidate_limit)
            .map(|c| c.4.clone())
            .collect();

        // one level beyond the candidates whose name is defined in one file only.
        let mut defining_files: HashMap<(String, String), BTreeSet<String>> = HashMap::new();
        let key = crate::domain::lookup::name_key;
        let wanted: HashSet<String> = expandable.iter().map(|(_, t, n)| {
            key(n, g.get_node(*t).map(node_props::language).unwrap_or(""))
        }).collect();
        // the files that define a name, by language (the table is by the same key)
        let definitions = |name: &str, files: &mut HashMap<(String, String), BTreeSet<String>>| {
            for node in lookup.functions(name).iter().filter_map(|id| g.get_node(*id).ok()) {
                files.entry((node_props::language(node).to_owned(), name.to_owned())).or_default().insert(node_props::path(node).to_owned());
            }
        };
        for name in &wanted {
            definitions(name, &mut defining_files);
        }
        let mut proven_seen: HashSet<NodeId> = direct_ids.clone();
        proven_seen.extend(indirect_impacted.iter().filter_map(|i| i.node_id.parse::<NodeId>().ok()));
        proven_seen.insert(start_node);
        let mut holders: Vec<(NodeId, NodeId, u32)> = Vec::new();
        let mut holder_ids: HashSet<NodeId> = HashSet::new();
        for (holder, target, name) in &expandable {
            let language = g.get_node(*target).map(node_props::language).unwrap_or("");
            let unambiguous = defining_files.get(&(language.to_owned(), key(name, language))).is_some_and(|f| f.len() == 1);
            if unambiguous && !proven_seen.contains(holder) && holder_ids.insert(*holder) {
                holders.push((*holder, *target, if *target == start_node { 2 } else { 3 }));
            }
        }
        holders.sort_unstable();
        let mut listed: HashSet<NodeId> = HashSet::new();
        let mut push = |items: &mut Vec<UnverifiedImpactItem>, source: NodeId, holder: NodeId, target: NodeId, depth: u32,
                        relation: &str, edge: Option<String>, line: Option<i64>| {
            if source == holder || proven_seen.contains(&source) || holder_ids.contains(&source) || !listed.insert(source) {
                return true;
            }
            // every item is collected, then paged
            let Ok(node) = g.get_node(source) else { return true };
            items.push(UnverifiedImpactItem {
                node_id: source.to_string(), name: node_props::name(node).to_string(),
                path: node_props::path(node).to_string(), depth, grade: "unverified".to_string(),
                impact_level: "potentially_affected".to_string(), relation: relation.to_string(),
                via_candidate_caller_id: holder.to_string(), via_candidate_target_id: target.to_string(),
                edge_id: edge, line,
            });
            true
        };
        // consumer edges into a candidate caller
        'edges: for (holder, target, depth) in &holders {
            for (source, edges) in consumers(&g, *holder) {
                let line = g.get_edge(edges[0].0).ok().and_then(|e| e.properties.get_int("call_site_line"));
                if !push(&mut unverified_impacted, source, *holder, *target, *depth, "consumer_edge",
                    Some(edges[0].0.to_string()), line) {
                    unverified_truncated = true;
                    break 'edges;
                }
            }
        }
        // unresolved sites naming a candidate caller (a named Function, its name defined in one file)
        let mut named_holders: Vec<(String, String, NodeId, NodeId, u32)> = Vec::new();
        for (holder, target, depth) in &holders {
            let Ok(node) = g.get_node(*holder) else { continue };
            let language = node_props::language(node);
            let name = simple_name(node_props::name(node));
            if node.node_type == codegraph::NodeType::Function && !name.is_empty() && !is_closure_name(node_props::name(node)) {
                named_holders.push((language.to_owned(), key(&name, language), *holder, *target, *depth));
            }
        }
        let wanted: HashSet<&str> = named_holders.iter().map(|(_, k, ..)| k.as_str()).collect();
        let mut holder_files: HashMap<(String, String), BTreeSet<String>> = HashMap::new();
        for name in wanted {
            definitions(name, &mut holder_files);
        }
        let mut holder_names: HashMap<String, Vec<(NodeId, NodeId, u32, String)>> = HashMap::new();
        for (language, k, holder, target, depth) in named_holders {
            if holder_files.get(&(language.clone(), k.clone())).is_some_and(|f| f.len() == 1) {
                holder_names.entry(k).or_default().push((holder, target, depth, language));
            }
        }
        if !holder_names.is_empty() && !unverified_truncated {
            let open = lookup.open_callers(holder_names.keys().map(String::as_str), true);
            'sites: for (id, node) in open.into_iter().filter_map(|id| Some((id, g.get_node(id).ok()?))) {
                let language = node_props::language(node);
                for site in open_calls_to(node, |callee| holder_names.contains_key(&key(&simple_name(callee), language))) {
                    if crate::domain::candidate::outgoing(&site, language) == "external" {
                        continue;
                    }
                    let callee = site.get("callee").and_then(|v| v.as_str()).unwrap_or("");
                    for (holder, target, depth, holder_language) in
                        holder_names.get(&key(&simple_name(callee), language)).into_iter().flatten()
                    {
                        // the key folds case only within one case-insensitive language
                        if holder_language != language {
                            continue;
                        }
                        if !push(&mut unverified_impacted, id, *holder, *target, *depth, "unresolved_name_compatible",
                            None, site.get("line").and_then(|v| v.as_i64())) {
                            unverified_truncated = true;
                            break 'sites;
                        }
                    }
                }
            }
        }
        unverified_impacted.sort_by(|a, b| (a.depth, &a.path, &a.node_id).cmp(&(b.depth, &b.path, &b.node_id)));
    }
    // counts over every unverified item, then the page
    let unverified_total = unverified_impacted.len();
    let unverified_files = unverified_impacted.iter().map(|i| i.path.as_str()).collect::<BTreeSet<_>>().len();
    let unverified_limit = options.unverified_limit.min(MAX_UNVERIFIED);
    let unverified_offset = options.unverified_offset;
    let unverified_impacted: Vec<UnverifiedImpactItem> =
        unverified_impacted.into_iter().skip(unverified_offset).take(unverified_limit).collect();
    let unverified_more = unverified_offset.saturating_add(unverified_impacted.len()) < unverified_total;
    unverified_truncated |= unverified_more;
    let unverified_impacted_page = serde_json::json!({
        "offset": unverified_offset, "limit": unverified_limit, "returned": unverified_impacted.len(),
        "total": unverified_total, "truncated": unverified_more, "hasMore": unverified_more,
        "order": "depth, path, node id",
    });
    let unresolved_returned = unresolved_candidates.len();
    let unresolved_candidates_page = serde_json::json!({
        "offset": candidate_offset, "limit": candidate_limit, "returned": unresolved_returned,
        "total": unresolved_total,
        "truncated": candidate_offset + unresolved_returned < unresolved_total,
        "hasMore": candidate_offset + unresolved_returned < unresolved_total,
        "order": "analyzed symbol, direct, indirect dependents; then path, line, caller",
    });

    let direct_impacted = impacted.len();
    let breaking_changes = impacted.iter().filter(|i| i.severity == "breaking").count();
    let warnings =
        impacted.iter().filter(|i| i.severity == "warning").count() + indirect_impacted.len();

    // Use all_callers (depth 3) for risk_level to account for transitive call exposure
    // Cross-project consumers elevate risk (external breakage is harder to coordinate)
    let caller_count = all_callers.len();
    let risk_level = match (change_type, caller_count) {
        ("delete", n) if n > 10 => "critical",
        ("delete", n) if n > 0 => "high",
        ("rename", n) if n > 10 => "high",
        ("rename", n) if n > 0 => "medium",
        ("modify", n) if n > 20 => "medium",
        ("modify", _) => "low",
        _ => "low",
    };

    let (used_fallback_field, fallback_message) = if used_fallback {
        (
            Some(true),
            Some(format!(
                "No symbol at line {}. Using nearest symbol '{}' instead.",
                requested_line.unwrap_or(0),
                symbol_name
            )),
        )
    } else {
        (None, None)
    };

    // a runtime bound to one repository has no supported cross-project model; the
    // name-match search of other projects is skipped and declared unsupported, never guessed.
    let isolated = std::env::var("CODEGRAPH_REPOSITORY_ID").is_ok_and(|v| !v.is_empty());
    let mut cross_project_impacts = if isolated {
        Vec::new()
    } else {
        let source_file = {
            let g = graph.read().await;
            g.get_node(start_node)
                .ok()
                .and_then(|n| n.properties.get_string("path").map(|s| s.to_string()))
        };
        find_cross_project_consumers(&symbol_name, source_file.as_deref(), change_type, current_project_slug)
    };
    for item in &mut cross_project_impacts {
        // Name match only: potentially affected, never a proven breaking change.
        item.severity = "warning".to_string();
    }
    let cross_project = if isolated {
        serde_json::json!({"status":"unsupported","reason":"repository_isolation"})
    } else {
        serde_json::json!({"status":"name_match_heuristic","count":cross_project_impacts.len()})
    };

    let elevated = !cross_project_impacts.is_empty();
    let risk_level = if elevated {
        match risk_level {
            "low" => "medium",
            "medium" => "high",
            _ => risk_level,
        }
    } else {
        risk_level
    };

    let total_impacted = direct_impacted + indirect_impacted.len() + cross_project_impacts.len();
    let proven_direct = impacted.iter().filter(|i| i.grade == "resolved_static").count();
    let transitive_only: Vec<&String> = indirect_files.difference(&direct_files).collect();
    let mut files: Vec<serde_json::Value> = direct_files
        .iter()
        .map(|p| serde_json::json!({"path":p,"reach":"direct"}))
        .collect();
    files.extend(transitive_only.iter().map(|p| serde_json::json!({"path":p,"reach":"transitive_only"})));
    let files_affected = files.len();

    let mut reasons = Vec::new();
    if unresolved_total > 0 {
        reasons.push("unresolved_name_compatible_call_sites");
    }
    if legacy_edges > 0 || impacted.iter().any(|i| i.grade != "resolved_static") {
        reasons.push("legacy_or_heuristic_edges");
    }
    if !boundary.is_empty() {
        reasons.push("indirect_depth_boundary");
    }
    if indirect_truncated {
        reasons.push("indirect_result_limit");
    }
    let complete = reasons.is_empty();
    let count_quality = if boundary.is_empty() && !indirect_truncated { "exact" } else { "lower_bound" };
    let counts = serde_json::json!({
        "direct_symbols": direct_impacted, "direct_proven": proven_direct,
        "direct_unverified": direct_impacted - proven_direct,
        "indirect_symbols": indirect_impacted.len(), "edges": edge_total.len(),
        "call_sites": call_site_total, "files": files_affected,
        "files_transitive_only": transitive_only.len(),
        "structural_relations": structural_relations.len(),
        "unresolved_candidates": unresolved_total,
        "unresolved_candidates_returned": unresolved_candidates.len(),
        "indirect_beyond_depth": boundary.len(),
        // heuristic direct dependents (closure containers, decorated functions), already in direct_unverified
        "direct_heuristic": impacted.iter().filter(|i| i.grade == "heuristic").count(),
        "unresolved_candidate_files": unresolved_candidate_files.len(),
        "unverified_symbols": unverified_total,
        "unverified_files": unverified_files,
        "unverified_truncated": unverified_truncated,
        "cross_project": if isolated { serde_json::Value::Null } else { serde_json::json!(cross_project_impacts.len()) },
        "quality": count_quality,
        "dedup": "direct/indirect by node id, edges by edge id, files by path",
    });
    let completeness = serde_json::json!({
        "status": if complete {"complete"} else {"partial"},
        "result": if direct_impacted + indirect_impacted.len() > 0 {"non_empty"} else if complete {"empty_complete"} else {"empty_partial"},
        "reasons": reasons,
        "unresolved_count_meaning": "unresolved call sites with a compatible name; not a number of missing callers",
        "recommended_verification": if complete { serde_json::Value::Null } else {
            serde_json::json!("complement with local text search, AST or a language server, then validate with tests") },
    });
    let risk_basis = serde_json::json!({
        "heuristic": true,
        "method": "change_type_x_transitive_callers_v1",
        "change_type": change_type,
        "transitive_callers_depth3": caller_count,
        "callers_source": "call graph index (Calls edges of every evidence grade, depth 3)",
        "cross_project_consumers": cross_project_impacts.len(),
        "rule": "delete: >10 critical, >0 high; rename: >10 high, >0 medium; modify: >20 medium, else low; cross-project consumers raise one level",
        "not_proof_of_compatibility": true,
    });
    let conclusions = serde_json::json!({
        "proven": if structural_change {"dependents over resolved edges require an update"} else {"dependents over resolved edges depend statically on the symbol"},
        "heuristic": ["risk_level", "indirect_impacted", "legacy_unverified edges", "cross_project_impacts"],
        "unverified": "unverifiedImpacted: one level beyond unresolved candidates, never proven nor counted as impacted",
        "not_claimed": "runtime breakage",
    });

    // every field above is computed over all direct dependents; only the placement of the
    // heuristic ones changes
    let heuristic_impacted: Vec<ImpactedSymbol> = impacted.iter().filter(|i| i.grade == "heuristic").cloned().collect();
    if !options.heuristic_in_impacted {
        impacted.retain(|i| i.grade != "heuristic");
    }
    let impact_contract = serde_json::json!({
        "version": 2,
        "heuristicPlacement": if options.heuristic_in_impacted { "impacted_and_heuristicImpacted" } else { "heuristicImpacted" },
    });

    ImpactResult {
        symbol_id: start_node.to_string(),
        symbol_name,
        change_type: change_type.to_string(),
        impacted,
        heuristic_impacted,
        impact_contract,
        indirect_impacted,
        cross_project_impacts,
        total_impacted,
        direct_impacted,
        risk_level: risk_level.to_string(),
        files_affected,
        breaking_changes,
        warnings,
        used_fallback: used_fallback_field,
        fallback_message,
        files_affected_direct: direct_files.len(),
        files,
        structural_relations,
        counts,
        completeness,
        unresolved_candidates,
        unresolved_candidate_files,
        unresolved_candidates_page,
        unverified_impacted,
        unverified_impacted_page,
        risk_basis,
        conclusions,
        cross_project,
    }
}

/// Search other indexed projects for functions that call, reference, or include
/// the given symbol.
///
/// Three search strategies per project:
/// 1. **Unresolved calls** — functions with `unresolved_calls` containing symbol name
/// 2. **Resolved calls** — `Calls` edges where target node name matches
/// 3. **Include/import tracking** — files that import the source file (for header changes)
fn find_cross_project_consumers(
    symbol_name: &str,
    source_file: Option<&str>,
    change_type: &str,
    current_project_slug: Option<&str>,
) -> Vec<CrossProjectImpact> {
    if symbol_name.is_empty() {
        return Vec::new();
    }

    // Short-circuit: when the current workspace is ephemeral (test
    // harness tempdir), cross-project answers from leftover slugs in
    // the shared graph.db are noise — the harness only cares about
    // results from the isolated tempdir under test.
    if current_project_slug
        .map(crate::memory::is_ephemeral_slug)
        .unwrap_or(false)
    {
        return Vec::new();
    }

    tracing::debug!(
        "[cross-project] Searching for '{}' (source: {:?}, change: {}, current: {:?})",
        symbol_name,
        source_file,
        change_type,
        current_project_slug
    );

    let db_path = match crate::memory::shared_graph_db_path() {
        Ok(p) if p.exists() => p,
        _ => {
            tracing::info!("[cross-project] No shared graph.db found");
            return Vec::new();
        }
    };

    // Open RocksDB, scan registry, then DROP the connection before per-project
    // loading — RocksDB uses exclusive locks, so only one connection at a time.
    let entries = {
        let rocks = match crate::shared_store::writer(&db_path) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("[cross-project] Failed to open graph.db: {}", e);
                return Vec::new();
            }
        };
        match StorageBackend::scan_prefix(&rocks, b"_registry:") {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!("[cross-project] Failed to scan registry: {}", e);
                return Vec::new();
            }
        }
        // rocks dropped here — lock released
    };

    tracing::debug!(
        "[cross-project] Found {} registered projects",
        entries.len()
    );

    let severity = match change_type {
        "delete" | "rename" => "breaking",
        "modify" => "warning",
        _ => "info",
    };

    // Extract the base file name from source path for include matching
    // e.g., "/path/to/ice_common.h" → "ice_common.h"
    let source_basename = source_file.and_then(|p| {
        std::path::Path::new(p)
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
    });

    let mut results = Vec::new();
    let current_slug = current_project_slug.unwrap_or("");

    for (key, value) in entries {
        let slug = String::from_utf8_lossy(&key)
            .strip_prefix("_registry:")
            .unwrap_or("")
            .to_string();

        if slug == current_slug || slug.is_empty() || crate::memory::is_ephemeral_slug(&slug) {
            continue;
        }

        let project_name = serde_json::from_slice::<serde_json::Value>(&value)
            .ok()
            .and_then(|v| {
                v.get("workspace").and_then(|n| n.as_str()).and_then(|p| {
                    std::path::Path::new(p)
                        .file_name()
                        .map(|f| f.to_string_lossy().to_string())
                })
            })
            .unwrap_or_else(|| slug.clone());

        let other_rocks = match crate::shared_store::writer(&db_path) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let namespaced = NamespacedBackend::new(Box::new(other_rocks), &slug);
        let mut other_graph = match CodeGraph::with_backend(Box::new(namespaced)) {
            Ok(g) => g,
            Err(_) => continue,
        };
        let _ = other_graph.detach_storage();

        let mut seen = HashSet::new();

        // Strategy 1: Unresolved calls containing the symbol name
        for (node_id, node) in other_graph.iter_nodes() {
            if let Some(calls) = node.properties.get_string_list_compat("unresolved_calls") {
                if calls.iter().any(|c| c == symbol_name) && seen.insert(node_id) {
                    results.push(CrossProjectImpact {
                        project: project_name.clone(),
                        symbol_name: node_props::name(node).to_string(),
                        path: node_props::path(node).to_string(),
                        line_start: node_props::line_start(node),
                        impact_type: "caller".to_string(),
                        signature: node
                            .properties
                            .get_string("signature")
                            .map(|s| s.to_string()),
                        severity: severity.to_string(),
                    });
                }
            }

            // Strategy 2: Unresolved type references containing the symbol name
            if let Some(refs) = node
                .properties
                .get_string_list_compat("unresolved_type_refs")
            {
                if refs.iter().any(|r| r == symbol_name) && seen.insert(node_id) {
                    results.push(CrossProjectImpact {
                        project: project_name.clone(),
                        symbol_name: node_props::name(node).to_string(),
                        path: node_props::path(node).to_string(),
                        line_start: node_props::line_start(node),
                        impact_type: "type_reference".to_string(),
                        signature: node
                            .properties
                            .get_string("signature")
                            .map(|s| s.to_string()),
                        severity: severity.to_string(),
                    });
                }
            }
        }

        // Strategy 3: Include/import tracking — find files that #include the source file
        // Follows Imports edges from CodeFile nodes to import nodes whose name matches
        // the source file basename (e.g., ice_common.h)
        if let Some(ref basename) = source_basename {
            for (file_id, file_node) in other_graph.iter_nodes() {
                if file_node.node_type != codegraph::NodeType::CodeFile {
                    continue;
                }
                // Check outgoing Imports edges from this file
                if let Ok(neighbors) = other_graph.get_neighbors(file_id, Direction::Outgoing) {
                    for target_id in neighbors {
                        if let Ok(edges) = other_graph.get_edges_between(file_id, target_id) {
                            for edge_id in edges {
                                if let Ok(edge) = other_graph.get_edge(edge_id) {
                                    if edge.edge_type == EdgeType::Imports {
                                        if let Ok(import_node) = other_graph.get_node(target_id) {
                                            let import_name = node_props::name(import_node);
                                            if import_name.contains(basename.as_str())
                                                && seen.insert(file_id)
                                            {
                                                results.push(CrossProjectImpact {
                                                    project: project_name.clone(),
                                                    symbol_name: node_props::name(file_node)
                                                        .to_string(),
                                                    path: node_props::path(file_node).to_string(),
                                                    line_start: 0,
                                                    impact_type: "includer".to_string(),
                                                    signature: None,
                                                    severity: severity.to_string(),
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if !results.is_empty() {
        tracing::info!(
            "Found {} cross-project consumers of '{}' across {} strategies",
            results.len(),
            symbol_name,
            if source_basename.is_some() { 3 } else { 2 },
        );
    }

    results
}

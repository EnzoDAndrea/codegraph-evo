// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites caller and callee lookup to report unresolved sites
//   and candidate callers with bounds, counts and classes, adds a windowed callee query, and adds tests.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Caller/callee graph traversal — transport-agnostic.
//!
//! Extracts the shared pattern from MCP get_callers/get_callees handlers.

use crate::ai_query::{CallInfo, QueryEngine};
use crate::domain::node_props;
use codegraph::{CodeGraph, NodeId, NodeType};
use std::collections::HashMap;
use serde::Serialize;
use tokio::sync::RwLock;

// ============================================================
// Response Types
// ============================================================

/// Diagnostic info emitted when no callers/callees are found.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct DiagnosticInfo {
    pub node_found: bool,
    pub node_id: String,
    pub symbol_name: String,
    pub total_edges_in_graph: usize,
    pub note: String,
}

/// Result of `get_callers`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CallersResult {
    pub status: String,
    pub complete: bool,
    pub unresolved_count: usize,
    /// unique identities, their call sites and files (sites never inflate identities).
    pub counts: serde_json::Value,
    /// the same unresolved sites by proven receiver class.
    pub unresolved_breakdown: serde_json::Value,
    pub unresolved_call_sites: Vec<serde_json::Value>,
    #[serde(rename = "unresolvedSitesAvailability")]
    pub unresolved_sites_availability: String,
    pub truncated: bool,
    pub returned: usize,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
    pub diagnostics: Vec<String>,
    pub callers: Vec<CallInfo>,
    /// callers of other functions with the same name (multi-arch copies). Name
    /// matches only: candidates, never merged into `callers` nor counted as proven.
    pub name_variant_candidates: Vec<CallInfo>,
    pub symbol_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<DiagnosticInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_fallback: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_message: Option<String>,
}

/// Result of `get_callees`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CalleesResult {
    pub status: String,
    pub complete: bool,
    pub unresolved_count: usize,
    /// unique identities, their call sites and files (sites never inflate identities).
    pub counts: serde_json::Value,
    /// the same unresolved sites by proven receiver class.
    pub unresolved_breakdown: serde_json::Value,
    pub unresolved_call_sites: Vec<serde_json::Value>,
    #[serde(rename = "unresolvedSitesAvailability")]
    pub unresolved_sites_availability: String,
    pub truncated: bool,
    pub returned: usize,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
    pub diagnostics: Vec<String>,
    pub callees: Vec<CallInfo>,
    /// callees of other functions with the same name (multi-arch copies). Name
    /// matches only: candidates, never merged into `callees` nor counted as proven.
    pub name_variant_candidates: Vec<CallInfo>,
    pub symbol_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<DiagnosticInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_fallback: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_message: Option<String>,
    /// the window applied to the open sites (`unresolvedOffset`) and the next one, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unresolved_offset: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unresolved_next_offset: Option<usize>,
}

// ============================================================
// Domain Functions
// ============================================================

/// at most this
/// many callers or callees per response (`hasMore`/`truncated` when cut).
const MAX_CALL_RELATIONS: usize = 2000;
/// At most this many unresolved call sites per response; `unresolved_count` stays exact and
/// `unresolvedSitesAvailability` says the list is partial.
const MAX_UNRESOLVED_SITES: usize = 500;

/// Get all callers of a symbol at the given depth.
///
/// Returns `CallersResult` matching the MCP codegraph_get_callers response shape.
pub(crate) async fn get_callers(
    graph: &RwLock<CodeGraph>,
    query_engine: &QueryEngine,
    node_id: NodeId,
    depth: u32,
    used_fallback: bool,
    requested_line: Option<u32>,
) -> CallersResult {
    let symbol_name = {
        let g = graph.read().await;
        g.get_node(node_id)
            .ok()
            .map(|n| node_props::name(n).to_string())
            .unwrap_or_default()
    };

    let mut result = query_engine.get_callers(node_id, depth).await;
    let mut variant_candidates: Vec<CallInfo> = Vec::new();

    // If no callers found, check for same-name variants in other files
    // (handles multi-arch C codebases where the same function exists in
    // arch-specific files like backdoorGcc32.c / backdoorGcc64.c)
    if result.is_empty() && !symbol_name.is_empty() && {
        let g = graph.read().await;
        g.get_node(node_id)
            .ok()
            .map(|n| n.properties.get_string("language") != Some("python"))
            .unwrap_or(false)
    } {
        let g = graph.read().await;
        let variants = find_same_name_variants(&g, &symbol_name, node_id);
        drop(g);
        for variant_id in variants {
            let variant_callers = query_engine.get_callers(variant_id, depth).await;
            variant_candidates.extend(variant_callers);
        }
    }

    let diagnostic = if result.is_empty() {
        let edge_count = {
            let g = graph.read().await;
            g.edge_count()
        };
        Some(DiagnosticInfo {
            node_found: true,
            node_id: node_id.to_string(),
            symbol_name: symbol_name.clone(),
            total_edges_in_graph: edge_count,
            note: "No callers found. This may indicate: (1) the function is not called \
                   anywhere, (2) the language parser doesn't extract call relationships, \
                   or (3) indexes need to be rebuilt."
                .to_string(),
        })
    } else {
        None
    };

    let (used_fallback_field, fallback_message) =
        build_fallback(used_fallback, requested_line, &symbol_name);

    let g = graph.read().await;
    let found = g.get_node(node_id).is_ok();
    // the possible callers are the open sites naming the target or, for depth > 1, a
    // caller of a level the traversal continues from; never the open sites inside those nodes (outgoing calls)
    let mut frontier: Vec<(NodeId, String)> = vec![(node_id, symbol_name.clone())];
    let mut reached = std::collections::HashSet::from([node_id]);
    for caller in result.iter().filter(|caller| caller.depth < depth) {
        if reached.insert(caller.node_id) {
            if let Ok(node) = g.get_node(caller.node_id) {
                frontier.push((caller.node_id, node_props::name(node).to_owned()));
            }
        }
    }
    let language = target_language(&g, node_id);
    let (mut unresolved_count, mut unresolved_call_sites, parse_errors, mut unresolved_breakdown) =
        collect_indexed_candidates(&g, &frontier, &language, Some(query_engine));
    if depth > 1 {
        let mut known: HashMap<NodeId, u32> = HashMap::from([(node_id, 0)]);
        for caller in &result {
            let d = known.entry(caller.node_id).or_insert(caller.depth);
            *d = (*d).min(caller.depth);
        }
        let mut depth_of: HashMap<String, u32> = HashMap::from([(symbol_name.clone(), 0)]);
        for (id, name) in &frontier {
            let d = known.get(id).copied().unwrap_or(0);
            let entry = depth_of.entry(name.clone()).or_insert(d);
            *entry = (*entry).min(d);
        }
        let added = continue_through_candidates(&g, node_id, depth, &language, &mut known, &mut depth_of, unresolved_call_sites.clone());
        if !added.is_empty() {
            let mut classified = classes(&added);
            for class in ["external_binding", "builtin", "standard_library"] {
                let before = unresolved_breakdown.get(class).and_then(|n| n.as_u64()).unwrap_or(0) as usize;
                *classified.entry(class.to_owned()).or_default() += before;
            }
            unresolved_count += added.len();
            unresolved_call_sites.extend(added);
            unresolved_breakdown = breakdown(unresolved_count, &classified);
            bound_sites(&mut unresolved_call_sites, std::slice::from_ref(&symbol_name), &language);
        }
    }
    let truncated = result.iter().any(|c| {
        c.depth >= depth && {
            g.get_neighbors(c.node_id, codegraph::Direction::Incoming)
                .unwrap_or_default()
                .iter()
                .any(|other| {
                    let (from, to) = (*other, c.node_id);
                    g.get_edges_between(from, to)
                        .unwrap_or_default()
                        .iter()
                        .any(|id| {
                            g.get_edge(*id)
                                .map(|e| e.edge_type == codegraph::EdgeType::Calls)
                                .unwrap_or(false)
                        })
                })
        }
    });
    let capped = result.len() > MAX_CALL_RELATIONS;
    result.truncate(MAX_CALL_RELATIONS);
    let depth_limited = truncated;
    let truncated = truncated || capped;
    for candidate in &mut variant_candidates {
        candidate.resolution_status = "candidate_same_name_variant".into();
    }
    variant_candidates.truncate(MAX_CALL_RELATIONS);
    let variants = !variant_candidates.is_empty();
    let complete = found && unresolved_count == 0 && !used_fallback && !parse_errors && !truncated && !variants;
    CallersResult {
        status: if !found {
            "target_not_found"
        } else if used_fallback {
            "target_ambiguous"
        } else if truncated {
            "truncated"
        } else if complete {
            "complete"
        } else {
            "partial"
        }
        .into(),
        complete,
        unresolved_count,
        counts: relation_counts(&result),
        unresolved_breakdown: unresolved_breakdown.clone(),
        unresolved_sites_availability: if unresolved_count == 0 {
            "not_applicable"
        } else if unresolved_call_sites.len() < unresolved_count {
            "partial_or_unavailable"
        } else {
            "available"
        }
        .into(),
        unresolved_call_sites,
        returned: result.len(),
        has_more: truncated,
        truncated,
        diagnostics: if complete {
            vec![]
        } else {
            let mut reasons=Vec::new();
            if !found {reasons.push("TARGET_NOT_FOUND".into());}
            if used_fallback {reasons.push("TARGET_AMBIGUOUS".into());}
            if parse_errors {reasons.push("PARSE_ERRORS".into());}
            if unresolved_count>0 {reasons.push("UNRESOLVED_STATIC_CALLS".into());}
            if depth_limited {reasons.push("DEPTH_LIMIT".into());}
            if capped {reasons.push("RESULT_LIMIT".into());}
            if variants {reasons.push("SAME_NAME_VARIANT_CANDIDATES".into());}
            reasons
        },
        callers: result,
        name_variant_candidates: variant_candidates,
        symbol_name,
        diagnostic,
        used_fallback: used_fallback_field,
        fallback_message,
    }
}

/// Get all callees of a symbol at the given depth.
///
/// Returns `CalleesResult` matching the MCP codegraph_get_callees response shape.
pub(crate) async fn get_callees(
    graph: &RwLock<CodeGraph>,
    query_engine: &QueryEngine,
    node_id: NodeId,
    depth: u32,
    used_fallback: bool,
    requested_line: Option<u32>,
) -> CalleesResult {
    get_callees_window(graph, query_engine, node_id, depth, used_fallback, requested_line, None).await
}

/// `get_callees` with the open sites listed from `unresolved_offset` (stable order, at most
/// [`MAX_UNRESOLVED_SITES`] per answer); `None` keeps the bounded selection of.
pub(crate) async fn get_callees_window(
    graph: &RwLock<CodeGraph>,
    query_engine: &QueryEngine,
    node_id: NodeId,
    depth: u32,
    used_fallback: bool,
    requested_line: Option<u32>,
    unresolved_offset: Option<usize>,
) -> CalleesResult {
    let symbol_name = {
        let g = graph.read().await;
        g.get_node(node_id)
            .ok()
            .map(|n| node_props::name(n).to_string())
            .unwrap_or_default()
    };

    let mut result = query_engine.get_callees(node_id, depth).await;
    let mut variant_candidates: Vec<CallInfo> = Vec::new();

    // Check same-name variants for callees (multi-arch dedup)
    if result.is_empty() && !symbol_name.is_empty() && {
        let g = graph.read().await;
        g.get_node(node_id)
            .ok()
            .map(|n| n.properties.get_string("language") != Some("python"))
            .unwrap_or(false)
    } {
        let g = graph.read().await;
        let variants = find_same_name_variants(&g, &symbol_name, node_id);
        drop(g);
        for variant_id in variants {
            let variant_callees = query_engine.get_callees(variant_id, depth).await;
            variant_candidates.extend(variant_callees);
        }
    }

    let diagnostic = if result.is_empty() {
        let edge_count = {
            let g = graph.read().await;
            g.edge_count()
        };
        Some(DiagnosticInfo {
            node_found: true,
            node_id: node_id.to_string(),
            symbol_name: symbol_name.clone(),
            total_edges_in_graph: edge_count,
            note: "No callees found. This may indicate: (1) the function doesn't call \
                   other functions, (2) the language parser doesn't extract call \
                   relationships, or (3) indexes need to be rebuilt."
                .to_string(),
        })
    } else {
        None
    };

    let (used_fallback_field, fallback_message) =
        build_fallback(used_fallback, requested_line, &symbol_name);

    let g = graph.read().await;
    let found = g.get_node(node_id).is_ok();
    // ordered: the open sites are listed, and cut, in this order
    let mut relevant = std::collections::BTreeSet::from([node_id]);
    // the open sites of a callee are calls one level further: listed only when the traversal
    // continues past that callee (depth < requested), never at the last level
    relevant.extend(result.iter().filter(|callee| callee.depth < depth).map(|callee| callee.node_id));
    // the closures of those nodes are part of their bodies, so are their open sites
    let owners: Vec<NodeId> = relevant.iter().copied().collect();
    for owner in owners {
        relevant.extend(crate::ai_query::QueryEngine::contained_closures(&g, owner));
    }
    let (unresolved_count, mut unresolved_call_sites, parse_errors, unresolved_breakdown) =
        collect_unresolved(&g, &relevant, &symbol_name, &target_language(&g, node_id), unresolved_offset.is_some());
    let listed_sites = unresolved_call_sites.len();
    let mut unresolved_next_offset = None;
    if let Some(offset) = unresolved_offset {
        let end = offset.saturating_add(MAX_UNRESOLVED_SITES).min(listed_sites);
        unresolved_call_sites = if offset < listed_sites { unresolved_call_sites[offset..end].to_vec() } else { Vec::new() };
        unresolved_next_offset = (end < listed_sites).then_some(end);
    }
    let truncated = result.iter().any(|c| {
        c.depth >= depth && {
            g.get_neighbors(c.node_id, codegraph::Direction::Outgoing)
                .unwrap_or_default()
                .iter()
                .any(|other| {
                    let (from, to) = (c.node_id, *other);
                    g.get_edges_between(from, to)
                        .unwrap_or_default()
                        .iter()
                        .any(|id| {
                            g.get_edge(*id)
                                .map(|e| e.edge_type == codegraph::EdgeType::Calls)
                                .unwrap_or(false)
                        })
                })
        }
    });
    let capped = result.len() > MAX_CALL_RELATIONS;
    result.truncate(MAX_CALL_RELATIONS);
    let depth_limited = truncated;
    let truncated = truncated || capped;
    for candidate in &mut variant_candidates {
        candidate.resolution_status = "candidate_same_name_variant".into();
    }
    variant_candidates.truncate(MAX_CALL_RELATIONS);
    let variants = !variant_candidates.is_empty();
    let complete = found && unresolved_count == 0 && !used_fallback && !parse_errors && !truncated && !variants;
    CalleesResult {
        status: if !found {
            "target_not_found"
        } else if used_fallback {
            "target_ambiguous"
        } else if truncated {
            "truncated"
        } else if complete {
            "complete"
        } else {
            "partial"
        }
        .into(),
        complete,
        unresolved_count,
        counts: relation_counts(&result),
        unresolved_breakdown: unresolved_breakdown.clone(),
        unresolved_sites_availability: if unresolved_count == 0 {
            "not_applicable"
        } else if (if unresolved_offset.is_some() { listed_sites } else { unresolved_call_sites.len() }) < unresolved_count {
            "partial_or_unavailable"
        } else {
            "available"
        }
        .into(),
        unresolved_call_sites,
        returned: result.len(),
        has_more: truncated,
        truncated,
        diagnostics: if complete {
            vec![]
        } else {
            let mut reasons=Vec::new();
            if !found {reasons.push("TARGET_NOT_FOUND".into());}
            if used_fallback {reasons.push("TARGET_AMBIGUOUS".into());}
            if parse_errors {reasons.push("PARSE_ERRORS".into());}
            if unresolved_count>0 {reasons.push("UNRESOLVED_STATIC_CALLS".into());}
            if depth_limited {reasons.push("DEPTH_LIMIT".into());}
            if capped {reasons.push("RESULT_LIMIT".into());}
            if variants {reasons.push("SAME_NAME_VARIANT_CANDIDATES".into());}
            reasons
        },
        callees: result,
        name_variant_candidates: variant_candidates,
        symbol_name,
        diagnostic,
        used_fallback: used_fallback_field,
        fallback_message,
        unresolved_offset,
        unresolved_next_offset,
    }
}

/// counts of a caller/callee list, deduplicated by node id; call sites are the
/// Calls edges of each pair, files the distinct paths of the identities.
fn relation_counts(relations: &[CallInfo]) -> serde_json::Value {
    let identities: std::collections::HashSet<NodeId> = relations.iter().map(|r| r.node_id).collect();
    let files: std::collections::HashSet<&str> = relations.iter().map(|r| r.symbol.location.file.as_str()).collect();
    let direct: Vec<&CallInfo> = relations.iter().filter(|r| r.depth == 1).collect();
    serde_json::json!({
        "identities": identities.len(),
        "direct": direct.len(),
        "directCallSites": direct.iter().map(|r| r.call_sites.len()).sum::<usize>(),
        "callSites": relations.iter().map(|r| r.call_sites.len()).sum::<usize>(),
        "files": files.len(),
        "dedup": "node id; call sites are the Calls edges of each returned pair",
    })
}

fn collect_unresolved(
    graph: &CodeGraph,
    relevant: &std::collections::BTreeSet<NodeId>,
    target_name: &str,
    target_language: &str,
    unbounded: bool,
) -> (usize, Vec<serde_json::Value>, bool, serde_json::Value) {
    let mut count = 0usize;
    // sites whose receiver the resolver proved external or builtin
    let mut classified: std::collections::BTreeMap<String, usize> = Default::default();
    let mut call_sites = Vec::new();
    let mut relevant_paths = std::collections::HashSet::new();
    for id in relevant {
        let Ok(node) = graph.get_node(*id) else {
            continue;
        };
        let path = node_props::path(&node);
        relevant_paths.insert(path.to_string());
        let node_sites = node
            .properties
            .get_string("unresolved_call_sites")
            .and_then(|json| serde_json::from_str::<Vec<serde_json::Value>>(json).ok())
            .unwrap_or_default();
        let stored_count = node.properties.get_int("unresolved_count").unwrap_or(0) as usize;
        count += stored_count.max(node_sites.len());
        for site in node_sites {
            let mut entry = serde_json::json!({
                "resolutionStatus": crate::domain::candidate::outgoing(&site, node_props::language(node)),
                "node_id": id.to_string(),
                "symbol": node_props::name(&node),
                "path": path,
                "callee": site.get("callee"),
                "line": site.get("line"),
            });
            crate::domain::candidate::evidence(&mut entry, &site);
            if let Some(class) = crate::domain::candidate::receiver_class(&site, &entry) {
                *classified.entry(class.to_owned()).or_default() += 1;
                entry["receiverClass"] = serde_json::json!(class);
            }
            call_sites.push(entry);
        }
    }

    let lookup = crate::domain::lookup::Lookup::of(graph);
    let parse_errors = relevant_paths.iter().any(|path| lookup.parse_errors().contains(path.as_str()));
    if unbounded {
        // every stored site, in a stable order (path, line, node, callee)
        let key = |v: &serde_json::Value| {
            (
                v.get("path").and_then(|p| p.as_str()).unwrap_or("").to_owned(),
                v.get("line").and_then(|l| l.as_i64()).unwrap_or(0),
                v.get("node_id").and_then(|n| n.as_str()).unwrap_or("").to_owned(),
                v.get("callee").and_then(|c| c.as_str()).unwrap_or("").to_owned(),
            )
        };
        call_sites.sort_by(|a, b| key(a).cmp(&key(b)).then_with(|| crate::domain::candidate::site_order(a, b)));
    } else {
        bound_sites(&mut call_sites, &[target_name.to_owned()], target_language);
    }
    (count, call_sites, parse_errors, breakdown(count, &classified))
}

/// the unresolved sites of
/// `get_callers`: every open site, held by any node, whose callee is the name of a
/// frontier node or has its simple name (case folded per), and that is
/// not held by that very node (a node's own open sites are its outgoing calls) unless it names that node itself
/// (`unresolved_recursion_candidate`). `frontier[0]` is the target; the
/// others are the callers the traversal continues from (depth > 1): their candidates carry `candidate_for`.
fn collect_caller_candidates(
    graph: &CodeGraph,
    frontier: &[(NodeId, String)],
    target_language: &str,
) -> (usize, Vec<serde_json::Value>, bool, serde_json::Value) {
    collect_indexed_candidates(graph, frontier, target_language, None)
}

fn collect_indexed_candidates(
    graph: &CodeGraph,
    frontier: &[(NodeId, String)],
    target_language: &str,
    engine: Option<&QueryEngine>,
) -> (usize, Vec<serde_json::Value>, bool, serde_json::Value) {
    let mut count = 0usize;
    let mut classified: std::collections::BTreeMap<String, usize> = Default::default();
    let mut call_sites = Vec::new();
    let returns = engine.map(QueryEngine::candidate_returns).unwrap_or_default();
    // only the nodes with an open call of these names are read
    let lookup = crate::domain::lookup::Lookup::of(graph);
    // (node, full name, simple name) of the frontier nodes with a name
    let names: Vec<(NodeId, &str, String)> = frontier
        .iter()
        .filter(|(_, name)| !name.is_empty())
        .map(|(id, name)| (*id, name.as_str(), node_props::simple_callee_name(name)))
        .collect();
    let mut simples: Vec<&str> = names.iter().map(|(_, _, simple)| simple.as_str()).collect();
    simples.sort_unstable();
    simples.dedup();
    // case folded only between nodes of one case-insensitive language
    let fold_language = node_props::is_case_insensitive_language(target_language).then_some(target_language);
    // the frontier by name (a site is looked up in it, not compared with thousands of names)
    let mut by_full: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_simple: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_folded: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, (_, name, simple)) in names.iter().enumerate() {
        by_full.entry(name).or_default().push(index);
        if !simple.is_empty() {
            by_simple.entry(simple).or_default().push(index);
            if fold_language.is_some() {
                by_folded.entry(simple.to_ascii_lowercase()).or_default().push(index);
            }
        }
    }
    if !names.is_empty() {
        for id in lookup.open_callers(simples.iter().copied(), fold_language.is_some()) {
            let Ok(node) = graph.get_node(id) else { continue };
            let fold = fold_language.is_some_and(|language| node_props::language(node) == language);
            // the frontier nodes a callee may name
            let named = |callee: &str| -> Vec<usize> {
                let simple = node_props::simple_callee_name(callee);
                let alike = if fold { by_folded.get(&simple.to_ascii_lowercase()) } else { by_simple.get(simple.as_str()) };
                let mut matched: Vec<usize> = by_full.get(callee).into_iter().chain(alike).flatten().copied().collect();
                matched.sort_unstable();
                matched.dedup();
                matched
            };
            let node_sites = crate::domain::lookup::open_calls_to(node, |callee| !named(callee).is_empty());
            // a closure's sites belong to its owner's body: the owner is the
            // candidate (and the node the frontier continues from), the closure is reported next to it
            let closure_owner = (!node_sites.is_empty() && QueryEngine::is_closure(graph, id))
                .then(|| QueryEngine::lambda_owner(graph, id))
                .flatten()
                .and_then(|owner| graph.get_node(owner).ok().map(|n| (owner, n)));
            let (holder, holder_node) = closure_owner.unwrap_or((id, node));
            for site in node_sites {
                let callee = site.get("callee").and_then(|value| value.as_str()).unwrap_or("");
                let matched = named(callee);
                // a frontier node's own open sites are outgoing calls, except
                // one naming that node itself: a possible recursion, the node a possible
                // caller of itself
                let recursion = matched.iter().any(|&index| names[index].0 == holder);
                let matched: Vec<usize> = if recursion {
                    matched.into_iter().filter(|&index| names[index].0 == holder).collect()
                } else {
                    matched.into_iter().filter(|&index| names[index].0 != holder).collect()
                };
                if matched.is_empty() {
                    continue;
                }
                count += 1;
                let mut entry = serde_json::json!({
                    "node_id": holder.to_string(),
                    "symbol": node_props::name(holder_node),
                    "path": node_props::path(holder_node),
                    "callee": callee,
                    "line": site.get("line"),
                    "relation": if recursion { "unresolved_recursion_candidate" } else { "unresolved_name_candidate" },
                });
                if let Some((target_id, target)) = matched.iter().filter_map(|&i| graph.get_node(names[i].0).ok().map(|t| (names[i].0, t)))
                    .min_by_key(|(id, target)| {
                        // (the choice among one needs no rank)
                        (if matched.len() > 1 { crate::domain::candidate::rank(holder_node, target, &site, &returns).0 } else { 0 }, *id)
                    }) {
                    entry["target_id"] = target_id.to_string().into();
                    crate::domain::candidate::annotate(&mut entry, holder_node, target, &site, &returns);
                }
                if closure_owner.is_some() {
                    entry["closure"] = serde_json::json!({"node_id": id.to_string(), "symbol": node_props::name(node)});
                }
                // a candidate caller of a caller (depth > 1), not of the target itself
                if !matched.iter().any(|&index| names[index].0 == frontier[0].0) {
                    let mut of: Vec<&str> = matched.iter().map(|&index| names[index].1).collect();
                    of.sort_unstable();
                    of.dedup();
                    entry["candidate_for"] = serde_json::json!(of);
                }
                if let Some(class) = crate::domain::candidate::receiver_class(&site, &entry) {
                    *classified.entry(class.to_owned()).or_default() += 1;
                    entry["receiverClass"] = serde_json::json!(class);
                    entry["relation"] = serde_json::json!("external_or_builtin_not_a_candidate");
                }
                call_sites.push(entry);
            }
        }
    }
    let parse_errors = !lookup.parse_errors().is_empty();
    let targets: Vec<String> = frontier.first().map(|(_, name)| name.clone()).into_iter().collect();
    call_sites.sort_by(|a, b| {
        use crate::domain::candidate::{priority, site_order};
        priority(a).cmp(&priority(b))
            .then_with(|| a["path"].as_str().cmp(&b["path"].as_str()))
            .then_with(|| a["line"].as_u64().cmp(&b["line"].as_u64()))
            .then_with(|| site_order(a, b))
    });
    bound_sites(&mut call_sites, &targets, target_language);
    (count, call_sites, parse_errors, breakdown(count, &classified))
}

/// for depth > 1 the traversal also continues from the possible callers (name
/// candidates and their callers), level by level up to `depth`: the open sites naming a candidate are its possible
/// callers (`candidate_for`), and the resolved `Calls` edges into a candidate are reported as `caller_of_candidate`,
/// never as resolved callers (the step to the candidate is unproven). No edge is created; external or builtin sites,
/// nodes that are not functions and nodes already reached are not continued from.
fn continue_through_candidates(
    graph: &CodeGraph,
    target: NodeId,
    depth: u32,
    language: &str,
    known: &mut HashMap<NodeId, u32>,
    depth_of: &mut HashMap<String, u32>,
    mut pending: Vec<serde_json::Value>,
) -> Vec<serde_json::Value> {
    let mut added = Vec::new();
    loop {
        // the target first with no name: every site found below is a candidate for a candidate (`candidate_for`)
        let mut next: Vec<(NodeId, String)> = vec![(target, String::new())];
        let mut continued = std::collections::HashSet::from([target]);
        let mut callers_of = Vec::new();
        for entry in &pending {
            let relation = entry.get("relation").and_then(|r| r.as_str()).unwrap_or("");
            if relation != "unresolved_name_candidate" && relation != "caller_of_candidate" {
                continue;
            }
            let Some(id) = entry.get("node_id").and_then(|n| n.as_str()).and_then(|n| n.parse::<NodeId>().ok()) else { continue };
            let level = match entry.get("candidate_for").and_then(|c| c.as_array()) {
                None => 1,
                Some(of) => 1 + of.iter().filter_map(|n| n.as_str().and_then(|n| depth_of.get(n))).min().copied().unwrap_or(depth),
            };
            if known.contains_key(&id) {
                continue;
            }
            known.insert(id, level);
            if level >= depth {
                continue;
            }
            let Ok(node) = graph.get_node(id) else { continue };
            if node.node_type != NodeType::Function {
                continue;
            }
            let name = node_props::name(node).to_owned();
            if name.is_empty() {
                continue;
            }
            let d = depth_of.entry(name.clone()).or_insert(level);
            *d = (*d).min(level);
            for from in graph.get_neighbors(id, codegraph::Direction::Incoming).unwrap_or_default() {
                for edge_id in graph.get_edges_between(from, id).unwrap_or_default() {
                    let Ok(edge) = graph.get_edge(edge_id) else { continue };
                    if edge.edge_type != codegraph::EdgeType::Calls || known.contains_key(&from) {
                        continue;
                    }
                    let Ok(caller) = graph.get_node(from) else { continue };
                    callers_of.push(serde_json::json!({
                        "node_id": from.to_string(),
                        "symbol": node_props::name(caller),
                        "path": node_props::path(caller),
                        "callee": name,
                        "line": edge.properties.get_int("call_site_line"),
                        "relation": "caller_of_candidate",
                        "candidate_for": [name],
                    }));
                }
            }
            if continued.insert(id) {
                next.push((id, name));
            }
        }
        let mut round = callers_of;
        if next.len() > 1 {
            let (_, sites, _, _) = collect_caller_candidates(graph, &next, language);
            round.extend(sites);
        }
        if round.is_empty() {
            return added;
        }
        added.extend(round.iter().cloned());
        pending = round;
    }
}

/// The receiver classes of reported sites, for [`breakdown`].
fn classes(sites: &[serde_json::Value]) -> std::collections::BTreeMap<String, usize> {
    let mut out = std::collections::BTreeMap::new();
    for class in sites.iter().filter_map(|s| s.get("receiverClass").and_then(|c| c.as_str())) {
        *out.entry(class.to_owned()).or_default() += 1;
    }
    out
}

/// at most [`MAX_UNRESOLVED_SITES`] sites, those naming one of `targets` first, then by
/// path and line (the others chosen in turn per `candidate_for`).
fn bound_sites(call_sites: &mut Vec<serde_json::Value>, targets: &[String], target_language: &str) {
    if call_sites.len() <= MAX_UNRESOLVED_SITES {
        return;
    }
    let simple = node_props::simple_callee_name;
    let fold = node_props::is_case_insensitive_language(target_language);
    let targets: Vec<(&str, String)> = targets.iter().filter(|t| !t.is_empty()).map(|t| (t.as_str(), simple(t))).collect();
    let key = |v: &serde_json::Value| {
        let callee = v.get("callee").and_then(|c| c.as_str()).unwrap_or("");
        let names_target = targets.iter().any(|(target, target_simple)| {
            callee == *target || (!target_simple.is_empty() && node_props::simple_names_match(&simple(callee), target_simple, fold))
        });
        (
            !names_target,
            crate::domain::candidate::priority(v),
            v.get("path").and_then(|p| p.as_str()).unwrap_or("").to_owned(),
            v.get("line").and_then(|l| l.as_i64()).unwrap_or(0),
            v.get("node_id").and_then(|n| n.as_str()).unwrap_or("").to_owned(),
            callee.to_owned(),
            v.get("column").and_then(|c| c.as_i64()).unwrap_or(0),
        )
    };
    call_sites.sort_by_cached_key(key);
    // the sites naming a target first; the rest shared in turn among the frontier names
    // they are candidates for (`candidate_for`), so that one common name never exhausts the bound; then the kept sites
    // in the usual order (target first, path, line)
    let group = |v: &serde_json::Value| v.get("candidate_for").map(|c| c.to_string()).unwrap_or_default();
    let (first, rest): (Vec<_>, Vec<_>) = std::mem::take(call_sites).into_iter().partition(|v| !key(v).0);
    let mut groups: std::collections::BTreeMap<String, std::collections::VecDeque<serde_json::Value>> = Default::default();
    for site in rest {
        groups.entry(group(&site)).or_default().push_back(site);
    }
    let mut kept = first;
    kept.truncate(MAX_UNRESOLVED_SITES);
    while kept.len() < MAX_UNRESOLVED_SITES && groups.values().any(|g| !g.is_empty()) {
        for queue in groups.values_mut() {
            if kept.len() >= MAX_UNRESOLVED_SITES {
                break;
            }
            if let Some(site) = queue.pop_front() {
                kept.push(site);
            }
        }
    }
    kept.sort_by_cached_key(key);
    *call_sites = kept;
}

/// the unresolved count split by the receiver class the resolver proved.
fn breakdown(count: usize, classified: &std::collections::BTreeMap<String, usize>) -> serde_json::Value {
    let external = classified.get("external_binding").copied().unwrap_or(0);
    let builtin = classified.get("builtin").copied().unwrap_or(0);
    serde_json::json!({
        "external_binding": external,
        "builtin": builtin,
        "standard_library": classified.get("standard_library").copied().unwrap_or(0),
        "unknown": count.saturating_sub(external + builtin + classified.get("standard_library").copied().unwrap_or(0)),
        "meaning": "unresolved_count split by the receiver class the resolver proved; unknown sites may be relevant",
    })
}

// ============================================================
// Private Helpers
// ============================================================

/// language of the target node ("" when unknown).
fn target_language(graph: &CodeGraph, id: NodeId) -> String {
    graph.get_node(id).map(|node| node_props::language(node).to_owned()).unwrap_or_default()
}

/// Find other function nodes with the same name but different node ID.
/// Used for multi-arch symbol deduplication (e.g. same function in
/// backdoorGcc32.c and backdoorGcc64.c).
fn find_same_name_variants(graph: &CodeGraph, name: &str, exclude_id: NodeId) -> Vec<NodeId> {
    let named = crate::domain::lookup::Lookup::of(graph).functions_named(graph, name);
    let variants = named.into_iter().filter(|id| *id != exclude_id).filter_map(|id| Some((id, graph.get_node(id).ok()?)));
    node_props::in_location_order(variants).into_iter().map(|(id, _)| id).collect()
}

fn build_fallback(
    used_fallback: bool,
    requested_line: Option<u32>,
    symbol_name: &str,
) -> (Option<bool>, Option<String>) {
    if used_fallback {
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
    }
}

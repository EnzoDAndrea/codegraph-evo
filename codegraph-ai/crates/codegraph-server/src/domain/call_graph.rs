// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Builds the call graph with diagnostics for unresolved call
//   sites, completeness and status, separates local sites from incoming candidates, and adds tests.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Call graph traversal — transport-agnostic.
//!
//! Extracts get_call_graph from MCP server.

use crate::ai_query::QueryEngine;
use crate::domain::node_props;
use codegraph::{CodeGraph, Node, NodeId, NodeType};
use serde::Serialize;
use tokio::sync::RwLock;

// ============================================================
// Response Types
// ============================================================

/// A node in the call graph.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CallGraphNode {
    pub id: String,
    pub name: String,
    pub depth: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    /// File path on disk (empty string if unknown).
    pub path: String,
    /// Function signature (empty string if not available).
    pub signature: String,
    pub line_start: u32,
    pub line_end: u32,
    pub col_start: u32,
    pub col_end: u32,
    /// Language of the file (empty string if unknown).
    pub language: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_method: Option<String>,
}

/// An edge in the call graph.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CallGraphEdge {
    pub from: String,
    pub to: String,
    #[serde(rename = "type")]
    pub edge_type: String,
    pub call_site_line: Option<u32>,
    #[serde(rename = "callSiteId", skip_serializing_if = "Option::is_none")]
    pub call_site_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolver: Option<String>,
    pub is_direct: bool,
    #[serde(rename = "resolutionStatus")]
    pub resolution_status: String,
}

/// Diagnostic information when no call relationships are found.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CallGraphDiagnostic {
    pub node_found: bool,
    pub total_edges_in_graph: usize,
    pub note: String,
}

/// Result of `get_call_graph`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CallGraphResult {
    pub status: String,
    pub complete: bool,
    pub candidate_count: usize,
    pub external_excluded: usize,
    pub candidate_sites: Vec<serde_json::Value>,
    pub unresolved_count: usize,
    pub unresolved_call_sites: Vec<serde_json::Value>,
    pub truncated: bool,
    pub diagnostics: Vec<String>,
    pub root: String,
    pub symbol_name: String,
    /// Full metadata for the root (queried) symbol. Used by LSP adapter to build root node.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_node: Option<CallGraphNode>,
    pub nodes: Vec<CallGraphNode>,
    pub edges: Vec<CallGraphEdge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<CallGraphDiagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_fallback: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_message: Option<String>,
}

// ============================================================
// Domain Function
// ============================================================

/// Build a call graph for a symbol.
///
/// `direction` is one of: "callers" | "callees" | "both"
///
/// `used_fallback` / `requested_line` add fallback metadata to the response.
pub(crate) async fn get_call_graph(
    graph: &RwLock<CodeGraph>,
    query_engine: &QueryEngine,
    start_node: NodeId,
    depth: u32,
    direction: &str,
    used_fallback: bool,
    requested_line: Option<u32>,
) -> CallGraphResult {
    // Get symbol name and root node metadata
    let (symbol_name, root_node) = {
        let g = graph.read().await;
        let name = g
            .get_node(start_node)
            .ok()
            .map(|n| node_props::name(n).to_string())
            .unwrap_or_default();
        let root = g
            .get_node(start_node)
            .ok()
            .map(|n| build_call_graph_node(start_node, n, 0, None));
        (name, root)
    };

    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut seen = std::collections::HashSet::new();
    seen.insert(start_node);
    // ordered: its open sites are listed
    let mut outgoing = std::collections::BTreeSet::from([start_node]);

    match direction {
        "callers" => {
            let callers = query_engine.get_callers(start_node, depth).await;
            let g = graph.read().await;
            for caller in callers {
                if seen.insert(caller.node_id) {
                    let node = g
                        .get_node(caller.node_id)
                        .ok()
                        .map(|n| build_call_graph_node(caller.node_id, n, caller.depth, Some("caller".to_string())))
                        .unwrap_or_else(|| CallGraphNode {
                            id: caller.node_id.to_string(),
                            name: caller.symbol.name,
                            depth: caller.depth,
                            direction: Some("caller".to_string()),
                            path: String::new(),
                            signature: String::new(),
                            line_start: 0,
                            line_end: 0,
                            col_start: 0,
                            col_end: 0,
                            language: String::new(),
                            route: None,
                            http_method: None,
                        });
                    nodes.push(node);
                    edges.push(CallGraphEdge {
                        from: caller.node_id.to_string(),
                        to: start_node.to_string(),
                        edge_type: "calls".to_string(),
                        call_site_line: None,
                        call_site_id: None,
                        column: None,
                        resolver: None,
                        resolution_status: "candidate".into(),
                        is_direct: true,
                    });
                }
            }
        }
        "callees" => {
            let callees = query_engine.get_callees(start_node, depth).await;
            let g = graph.read().await;
            for callee in callees {
                outgoing.insert(callee.node_id);
                if seen.insert(callee.node_id) {
                    let node = g
                        .get_node(callee.node_id)
                        .ok()
                        .map(|n| build_call_graph_node(callee.node_id, n, callee.depth, Some("callee".to_string())))
                        .unwrap_or_else(|| CallGraphNode {
                            id: callee.node_id.to_string(),
                            name: callee.symbol.name,
                            depth: callee.depth,
                            direction: Some("callee".to_string()),
                            path: String::new(),
                            signature: String::new(),
                            line_start: 0,
                            line_end: 0,
                            col_start: 0,
                            col_end: 0,
                            language: String::new(),
                            route: None,
                            http_method: None,
                        });
                    nodes.push(node);
                    edges.push(CallGraphEdge {
                        from: start_node.to_string(),
                        to: callee.node_id.to_string(),
                        edge_type: "calls".to_string(),
                        call_site_line: None,
                        call_site_id: None,
                        column: None,
                        resolver: None,
                        resolution_status: "candidate".into(),
                        is_direct: true,
                    });
                }
            }
        }
        _ => {
            // Both directions
            let callers = query_engine.get_callers(start_node, depth).await;
            let callees = query_engine.get_callees(start_node, depth).await;
            let g = graph.read().await;

            for caller in callers {
                if seen.insert(caller.node_id) {
                    let mut node = g
                        .get_node(caller.node_id)
                        .ok()
                        .map(|n| {
                            build_call_graph_node(
                                caller.node_id,
                                n,
                                caller.depth,
                                Some("caller".to_string()),
                            )
                        })
                        .unwrap_or_else(|| CallGraphNode {
                            id: caller.node_id.to_string(),
                            name: caller.symbol.name,
                            depth: caller.depth,
                            direction: Some("caller".to_string()),
                            path: String::new(),
                            signature: String::new(),
                            line_start: 0,
                            line_end: 0,
                            col_start: 0,
                            col_end: 0,
                            language: String::new(),
                            route: None,
                            http_method: None,
                        });
                    node.direction = Some("caller".to_string());
                    nodes.push(node);
                    edges.push(CallGraphEdge {
                        from: caller.node_id.to_string(),
                        to: start_node.to_string(),
                        edge_type: "calls".to_string(),
                        call_site_line: None,
                        call_site_id: None,
                        column: None,
                        resolver: None,
                        resolution_status: "candidate".into(),
                        is_direct: true,
                    });
                }
            }

            for callee in callees {
                outgoing.insert(callee.node_id);
                if seen.insert(callee.node_id) {
                    let mut node = g
                        .get_node(callee.node_id)
                        .ok()
                        .map(|n| {
                            build_call_graph_node(
                                callee.node_id,
                                n,
                                callee.depth,
                                Some("callee".to_string()),
                            )
                        })
                        .unwrap_or_else(|| CallGraphNode {
                            id: callee.node_id.to_string(),
                            name: callee.symbol.name,
                            depth: callee.depth,
                            direction: Some("callee".to_string()),
                            path: String::new(),
                            signature: String::new(),
                            line_start: 0,
                            line_end: 0,
                            col_start: 0,
                            col_end: 0,
                            language: String::new(),
                            route: None,
                            http_method: None,
                        });
                    node.direction = Some("callee".to_string());
                    nodes.push(node);
                    edges.push(CallGraphEdge {
                        from: start_node.to_string(),
                        to: callee.node_id.to_string(),
                        edge_type: "calls".to_string(),
                        call_site_line: None,
                        call_site_id: None,
                        column: None,
                        resolver: None,
                        resolution_status: "candidate".into(),
                        is_direct: true,
                    });
                }
            }
        }
    }

    // Preserve actual graph topology and call-site evidence at every traversal depth.
    let (truncated, parse_errors) = {
        let g = graph.read().await;
        // by node and by identifier
        let mut members: Vec<NodeId> = seen.iter().copied().collect();
        members.sort_unstable();
        // the edges of these nodes, not of the repository
        let calls_between = |from: NodeId, to: NodeId| {
            g.get_edges_between(from, to).unwrap_or_default().into_iter().filter_map(|id| g.get_edge(id).ok())
                .filter(|e| e.edge_type == codegraph::EdgeType::Calls).collect::<Vec<_>>()
        };
        let near = |id: NodeId, direction| g.get_neighbors(id, direction).unwrap_or_default();
        edges = members
            .iter()
            .flat_map(|&from| near(from, codegraph::Direction::Outgoing).into_iter().map(move |to| (from, to)))
            .filter(|(_, to)| seen.contains(to))
            .flat_map(|(from, to)| calls_between(from, to))
            .map(|e| CallGraphEdge {
                from: e.source_id.to_string(),
                to: e.target_id.to_string(),
                edge_type: "calls".into(),
                call_site_id: e.properties.get_string("call_site_id").map(str::to_owned),
                column: e.properties.get_int("call_site_column"),
                resolver: e.properties.get_string("resolver").map(str::to_owned),
                call_site_line: e
                    .properties
                    .get_int("call_site_line")
                    .map(|v| v as u32)
                    .or_else(|| {
                        e.properties
                            .get_string("call_site_line")
                            .and_then(|v| v.parse().ok())
                    }),
                is_direct: e.properties.get_bool("is_direct")
                    .or_else(|| e.properties.get_string("is_direct").and_then(|s| s.parse().ok())).unwrap_or(true),
                resolution_status:
                    if e.properties.get_int("resolver_evidence_version") == Some(1) {
                        "resolved_static"
                    } else {
                        "legacy_unverified"
                    }
                    .into(),
            })
            .collect();
        let boundary = members.iter().any(|&id| {
            (direction != "callees"
                && near(id, codegraph::Direction::Incoming).into_iter().any(|from| !seen.contains(&from) && !calls_between(from, id).is_empty()))
                || (direction != "callers"
                    && near(id, codegraph::Direction::Outgoing).into_iter().any(|to| !seen.contains(&to) && !calls_between(id, to).is_empty()))
        });
        let relevant_paths: std::collections::HashSet<String> = seen
            .iter()
            .filter_map(|id| g.get_node(*id).ok())
            .map(|node| node_props::path(&node).to_string())
            .collect();
        let lookup = crate::domain::lookup::Lookup::of(&g);
        let errors = if direction == "callees" {
            relevant_paths.iter().any(|path| lookup.parse_errors().contains(path.as_str()))
        } else {
            !lookup.parse_errors().is_empty()
        };
        (boundary, errors)
    };
    let diagnostic = if nodes.is_empty() {
        let edge_count = {
            let g = graph.read().await;
            g.edge_count()
        };
        Some(CallGraphDiagnostic {
            node_found: true,
            total_edges_in_graph: edge_count,
            note: "No call relationships found. Call graph analysis depends on language \
                   parser support for extracting call edges. Some parsers may have \
                   limited call extraction capabilities."
                .to_string(),
        })
    } else {
        None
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

    let returns = query_engine.candidate_returns();
    let mut external_excluded = 0usize;
    let (unresolved_count, unresolved_call_sites, mut candidate_sites) = {
        let g = graph.read().await;
        let mut count = 0usize;
        let mut sites = Vec::new();
        let mut candidates = Vec::new();
        if direction != "callers" {
            for id in &outgoing {
                let Ok(node) = g.get_node(*id) else {
                    continue;
                };
                let stored = node.properties.get_int("unresolved_count").unwrap_or(0).max(0) as usize;
                let raw_sites = node
                    .properties
                    .get_string("unresolved_call_sites")
                    .and_then(|json| serde_json::from_str::<Vec<serde_json::Value>>(json).ok())
                    .unwrap_or_default();
                count += stored.max(raw_sites.len());
                for site in raw_sites {
                    let mut entry = serde_json::json!({
                        "node_id": id.to_string(),
                        "symbol": node_props::name(&node),
                        "path": node_props::path(&node),
                        "resolutionStatus": crate::domain::candidate::outgoing(&site, node_props::language(node)),
                        "callee": site.get("callee"),
                        "line": site.get("line"),
                    });
                    crate::domain::candidate::evidence(&mut entry, &site);
                    sites.push(entry);
                }
            }
        }
        if direction != "callees" {
            let target_name = g
                .get_node(start_node)
                .ok()
                .map(|node| node_props::name(&node).to_string())
                .unwrap_or_default();
            // the same simple-name helper as callers and impact (`/`, `<…>`, `->`, `\\`)
            let target_simple = node_props::simple_callee_name(&target_name);
            let target_simple = target_simple.as_str();
            // case folded only between nodes of one case-insensitive language
            let target_language = g.get_node(start_node).map(|node| node_props::language(node).to_owned()).unwrap_or_default();
            let fold_language = node_props::is_case_insensitive_language(&target_language).then_some(target_language.as_str());
            if !target_simple.is_empty() {
                let holders = crate::domain::lookup::Lookup::of(&g).open_callers([target_simple], fold_language.is_some());
                for id in holders {
                    let Ok(node) = g.get_node(id) else { continue };
                    // every node holding sites (Function, CodeFile, Class, module holders)
                    if id == start_node {
                        continue;
                    }
                    // A C++ method cannot be identified by a bare name from an unrelated language.
                    let language = node_props::language(node);
                    if target_language == "cpp" && !matches!(language, "" | "c" | "cpp") {
                        continue;
                    }
                    let fold = fold_language.is_some_and(|target| language == target);
                    let node_sites = node
                        .properties
                        .get_string("unresolved_call_sites")
                        .and_then(|json| serde_json::from_str::<Vec<serde_json::Value>>(json).ok())
                        .unwrap_or_default();
                    for site in node_sites {
                        let callee = site.get("callee").and_then(|value| value.as_str()).unwrap_or("");
                        let callee_simple = node_props::simple_callee_name(callee);
                        if callee == target_name || node_props::simple_names_match(&callee_simple, target_simple, fold) {
                            if g.get_node(start_node).is_ok_and(|t| crate::domain::candidate::external_for(&site, node, t)) {
                                external_excluded += 1;
                                continue;
                            }
                            let mut entry = serde_json::json!({
                                "node_id": id.to_string(),
                                "symbol": node_props::name(node),
                                "path": node_props::path(node),
                                "callee": callee,
                                "line": site.get("line"),
                                "target_id": start_node.to_string(),
                                "relation": "unresolved_name_candidate",
                            });
                            if let Ok(target) = g.get_node(start_node) {
                                crate::domain::candidate::annotate(&mut entry, node, target, &site, &returns);
                            }
                            candidates.push(entry);
                        }
                    }
                }
            }
        }
        (count, sites, candidates)
    };
    candidate_sites.sort_by(|a,b| {
        let rank = crate::domain::candidate::priority;
        rank(a).cmp(&rank(b))
            .then_with(|| a["candidateOrder"].as_u64().cmp(&b["candidateOrder"].as_u64()))
            .then_with(|| a["path"].as_str().cmp(&b["path"].as_str()))
            .then_with(|| a["line"].as_u64().cmp(&b["line"].as_u64()))
            .then_with(|| a["node_id"].as_str().cmp(&b["node_id"].as_str()))
            .then_with(|| crate::domain::candidate::site_order(a, b))
    });
    let candidate_count = candidate_sites.len();
    let complete = root_node.is_some()
        && candidate_count == 0
        && unresolved_count == 0
        && !used_fallback
        && !truncated
        && !parse_errors;
    CallGraphResult {
        status: if root_node.is_none() {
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
        unresolved_call_sites,
        candidate_count,
        external_excluded,
        candidate_sites,
        truncated,
        diagnostics: call_graph_diagnostics(
            complete,
            candidate_count,
            unresolved_count,
            truncated,
            parse_errors,
            used_fallback,
        ),
        root: start_node.to_string(),
        symbol_name,
        root_node,
        nodes,
        edges,
        diagnostic,
        used_fallback: used_fallback_field,
        fallback_message,
    }
}

fn call_graph_diagnostics(
    complete: bool,
    candidate_count: usize,
    unresolved_count: usize,
    truncated: bool,
    parse_errors: bool,
    used_fallback: bool,
) -> Vec<String> {
    let mut diagnostics = Vec::new();
    if candidate_count > 0 {
        diagnostics.push(format!("{candidate_count} incoming name matches in candidate_sites are not proven call edges"));
    }
    if unresolved_count > 0 {
        diagnostics.push(format!(
            "{unresolved_count} unresolved call site(s); inspect unresolved_call_sites, which are not proven call edges"
        ));
    }
    if truncated {
        diagnostics.push("Call graph traversal reached its depth boundary".into());
    }
    if parse_errors {
        diagnostics.push("One or more indexed source files contain parse errors".into());
    }
    if used_fallback {
        diagnostics.push("Requested location resolved using a nearby symbol".into());
    }
    if !complete && diagnostics.is_empty() {
        diagnostics.push("Call graph completeness could not be certified".into());
    }
    diagnostics
}

// ============================================================
// Private Helpers
// ============================================================

/// Build a `CallGraphNode` from a graph `Node`, populating all metadata fields.
fn build_call_graph_node(
    node_id: NodeId,
    node: &Node,
    depth: u32,
    direction: Option<String>,
) -> CallGraphNode {
    let name = node_props::name(node).to_string();
    let path = node_props::path(node).to_string();
    let signature = node
        .properties
        .get_string("signature")
        .unwrap_or("")
        .to_string();
    let line_start = node_props::line_start(node);
    let line_end = node_props::line_end(node);
    let col_start = node_props::col_start_from_props(&node.properties);
    let col_end = node_props::col_end_from_props(&node.properties);
    let language = {
        let l = node_props::language(node);
        if l.is_empty() {
            String::new()
        } else {
            l.to_string()
        }
    };
    CallGraphNode {
        id: node_id.to_string(),
        name,
        depth,
        direction,
        path,
        signature,
        line_start,
        line_end,
        col_start,
        col_end,
        language,
        route: node.properties.get_string("route").map(str::to_owned),
        http_method: node.properties.get_string("http_method").map(str::to_owned),
    }
}

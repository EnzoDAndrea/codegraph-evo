// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Extends the related-tests and call-graph responses with totals,
//   status, completeness, unresolved call sites, diagnostics, truncation and route fields.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Custom LSP request handlers for graph-based features.

use crate::backend::CodeGraphBackend;
use crate::domain::node_props;
use codegraph::Node;
use serde::{Deserialize, Serialize};
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::{Position, Range, Url};

// ==========================================
// Dependency Graph Request
// ==========================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyGraphParams {
    pub uri: String,
    pub depth: Option<usize>,
    pub include_external: Option<bool>,
    pub direction: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyNode {
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub node_type: String,
    pub language: String,
    pub uri: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyEdge {
    pub from: String,
    pub to: String,
    #[serde(rename = "type")]
    pub edge_type: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyGraphResponse {
    pub nodes: Vec<DependencyNode>,
    pub edges: Vec<DependencyEdge>,
}

// ==========================================
// Related Tests Request
// ==========================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelatedTestsParams {
    pub uri: String,
    pub position: Position,
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelatedTest {
    pub uri: String,
    pub test_name: String,
    pub relationship: String,
    pub range: Range,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelatedTestsResponse {
    pub tests: Vec<RelatedTest>,
    pub total: usize,
    pub status: String,
    pub complete: bool,
    pub unresolved_count: usize,
    pub unresolved_call_sites: Vec<serde_json::Value>,
    pub diagnostics: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

impl CodeGraphBackend {
    pub async fn handle_get_dependency_graph(
        &self,
        params: DependencyGraphParams,
    ) -> Result<DependencyGraphResponse> {
        let uri = Url::parse(&params.uri)
            .map_err(|_| tower_lsp::jsonrpc::Error::invalid_params("Invalid URI"))?;

        let path = uri
            .to_file_path()
            .map_err(|_| tower_lsp::jsonrpc::Error::invalid_params("Invalid file path"))?;

        let depth = params.depth.unwrap_or(3);
        let include_external = params.include_external.unwrap_or(false);
        let path_str = path.to_string_lossy().to_string();
        let dir_param = params.direction.as_deref().unwrap_or("both");

        let result = {
            let graph = self.graph.read().await;
            crate::domain::dependency_graph::get_dependency_graph(
                &graph, &path_str, depth, dir_param,
            )
        };

        // Convert domain nodes → LSP DependencyNode, applying include_external filter
        let nodes = result
            .nodes
            .into_iter()
            .filter(|n| include_external || !n.is_external)
            .map(|n| {
                // Use path from domain; fall back to symbol_index for nodes without a path.
                let uri = if n.path.is_empty() {
                    self.symbol_index
                        .find_file_for_node(n.id.parse().unwrap_or_default())
                        .and_then(|p| p.to_str().map(|s| format!("file://{s}")))
                        .unwrap_or_default()
                } else {
                    n.path
                };
                DependencyNode {
                    id: n.id,
                    label: n.name,
                    node_type: n.node_type,
                    language: n.language,
                    uri,
                }
            })
            .collect();

        let edges = result
            .edges
            .into_iter()
            .map(|e| DependencyEdge {
                from: e.from,
                to: e.to,
                edge_type: e.edge_type,
            })
            .collect();

        Ok(DependencyGraphResponse { nodes, edges })
    }

    /// Find tests related to a symbol at the given position — delegates to domain::related_tests.
    pub async fn handle_find_related_tests(
        &self,
        params: RelatedTestsParams,
    ) -> Result<RelatedTestsResponse> {
        let uri = Url::parse(&params.uri)
            .map_err(|_| tower_lsp::jsonrpc::Error::invalid_params("Invalid URI"))?;

        let path = uri
            .to_file_path()
            .map_err(|_| tower_lsp::jsonrpc::Error::invalid_params("Invalid file path"))?;

        let path_str = path.to_string_lossy().to_string();
        let limit = params.limit.unwrap_or(10);

        let graph = self.graph.read().await;

        // Resolve target node at the given position (optional — domain handles None)
        let target_node_id = self.find_node_at_position(&graph, &path, params.position)?;

        let domain_params = crate::domain::related_tests::FindRelatedTestsParams {
            path: path_str,
            target_node_id,
            limit,
        };

        let result = crate::domain::related_tests::find_related_tests(
            &graph,
            &self.query_engine,
            domain_params,
        )
        .await;

        let mut tests = Vec::new();
        for entry in &result.tests {
            // Convert domain entry to LSP RelatedTest with proper Range
            let range = graph
                .get_node(entry.node_id)
                .ok()
                .and_then(Self::node_to_range);

            if let Some(range) = range {
                tests.push(RelatedTest {
                    uri: entry.path.clone(),
                    test_name: entry.name.clone(),
                    relationship: entry.relationship.clone(),
                    range,
                });
            }
        }

        Ok(RelatedTestsResponse {
            tests,
            total: result.total,
            status: result.status,
            complete: result.complete,
            unresolved_count: result.unresolved_count,
            unresolved_call_sites: result.unresolved_call_sites,
            diagnostics: result.diagnostics,
            truncated: Some(result.truncated),
        })
    }


    fn node_to_range(node: &Node) -> Option<Range> {
        let start_line = node_props::line_start(node).saturating_sub(1);
        let end_line = node_props::line_end(node).saturating_sub(1);

        Some(Range {
            start: Position {
                line: start_line,
                character: node_props::col_start_from_props(&node.properties),
            },
            end: Position {
                line: end_line,
                character: node_props::col_end_from_props(&node.properties),
            },
        })
    }
}

// ==========================================
// Call Graph Request
// ==========================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallGraphParams {
    pub uri: String,
    pub position: Position,
    pub direction: Option<String>,
    pub depth: Option<usize>,
    pub include_external: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionNode {
    pub id: String,
    pub name: String,
    pub signature: String,
    pub uri: String,
    pub range: Range,
    pub language: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_method: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallEdge {
    pub from: String,
    pub to: String,
    pub call_sites: Vec<Range>,
    pub is_recursive: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallGraphResponse {
    pub status: String,
    pub complete: bool,
    pub unresolved_count: usize,
    pub unresolved_call_sites: Vec<serde_json::Value>,
    pub truncated: bool,
    pub diagnostics: Vec<String>,
    pub root: Option<FunctionNode>,
    pub nodes: Vec<FunctionNode>,
    pub edges: Vec<CallEdge>,
}

impl CodeGraphBackend {
    pub async fn handle_get_call_graph(
        &self,
        params: CallGraphParams,
    ) -> Result<CallGraphResponse> {
        let uri = Url::parse(&params.uri)
            .map_err(|_| tower_lsp::jsonrpc::Error::invalid_params("Invalid URI"))?;

        let path = uri
            .to_file_path()
            .map_err(|_| tower_lsp::jsonrpc::Error::invalid_params("Invalid file path"))?;

        let depth = params.depth.unwrap_or(3) as u32;
        let dir_param = params.direction.as_deref().unwrap_or("both");

        let node_id = {
            let graph = self.graph.read().await;
            match self.find_node_at_position(&graph, &path, params.position)? {
                Some(id) => id,
                None => {
                    return Ok(CallGraphResponse {
                        status: "target_not_found".into(),
                        complete: false,
                        unresolved_count: 0,
                        unresolved_call_sites: Vec::new(),
                        truncated: false,
                        diagnostics: vec!["Target symbol was not found at the requested location".into()],
                        root: None,
                        nodes: Vec::new(),
                        edges: Vec::new(),
                    })
                }
            }
        };

        let result = crate::domain::call_graph::get_call_graph(
            &self.graph,
            &self.query_engine,
            node_id,
            depth,
            dir_param,
            false,
            None,
        )
        .await;

        // Convert domain root_node → LSP FunctionNode (use params.uri for root path)
        let root = result.root_node.as_ref().map(|rn| {
            let uri = if rn.path.is_empty() {
                params.uri.clone()
            } else {
                rn.path.clone()
            };
            domain_node_to_function_node(rn, uri)
        });

        // Convert domain nodes → LSP FunctionNode
        let nodes: Vec<FunctionNode> = result
            .nodes
            .iter()
            .map(|n| {
                let uri = if n.path.is_empty() {
                    self.symbol_index
                        .find_file_for_node(n.id.parse().unwrap_or_default())
                        .and_then(|p| p.to_str().map(|s| format!("file://{s}")))
                        .unwrap_or_default()
                } else {
                    n.path.clone()
                };
                domain_node_to_function_node(n, uri)
            })
            .collect();

        // Convert domain edges → LSP CallEdge
        let edges: Vec<CallEdge> = result
            .edges
            .iter()
            .map(|e| {
                let is_recursive = e.from == e.to;
                CallEdge {
                    from: e.from.clone(),
                    to: e.to.clone(),
                    call_sites: Vec::new(),
                    is_recursive,
                }
            })
            .collect();

        Ok(CallGraphResponse {
            status: result.status,
            complete: result.complete,
            unresolved_count: result.unresolved_count,
            unresolved_call_sites: result.unresolved_call_sites,
            truncated: result.truncated,
            diagnostics: result.diagnostics,
            root,
            nodes,
            edges,
        })
    }
}

/// Convert a domain `CallGraphNode` to an LSP `FunctionNode`.
fn domain_node_to_function_node(
    node: &crate::domain::call_graph::CallGraphNode,
    uri: String,
) -> FunctionNode {
    FunctionNode {
        id: node.id.clone(),
        name: node.name.clone(),
        signature: node.signature.clone(),
        uri,
        range: Range {
            start: Position {
                line: node.line_start.saturating_sub(1),
                character: node.col_start,
            },
            end: Position {
                line: node.line_end.saturating_sub(1),
                character: node.col_end,
            },
        },
        language: node.language.clone(),
        route: node.route.clone(),
        http_method: node.http_method.clone(),
    }
}

// ==========================================
// Impact Analysis Request
// ==========================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactAnalysisParams {
    pub uri: String,
    pub position: Position,
    pub analysis_type: String, // "modify", "delete", "rename"
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectImpact {
    pub uri: String,
    pub range: Range,
    #[serde(rename = "type")]
    pub impact_type: String,
    pub severity: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndirectImpact {
    pub uri: String,
    pub path: Vec<String>,
    pub severity: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AffectedTest {
    pub uri: String,
    pub test_name: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactSummary {
    pub files_affected: usize,
    pub breaking_changes: usize,
    pub warnings: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactAnalysisResponse {
    pub direct_impact: Vec<DirectImpact>,
    pub indirect_impact: Vec<IndirectImpact>,
    pub affected_tests: Vec<AffectedTest>,
    pub summary: ImpactSummary,
}

impl CodeGraphBackend {
    pub async fn handle_analyze_impact(
        &self,
        params: ImpactAnalysisParams,
    ) -> Result<ImpactAnalysisResponse> {
        let uri = Url::parse(&params.uri)
            .map_err(|_| tower_lsp::jsonrpc::Error::invalid_params("Invalid URI"))?;

        let path = uri
            .to_file_path()
            .map_err(|_| tower_lsp::jsonrpc::Error::invalid_params("Invalid file path"))?;

        let node_id = {
            let graph = self.graph.read().await;
            match self.find_node_at_position(&graph, &path, params.position)? {
                Some(id) => id,
                None => {
                    return Ok(ImpactAnalysisResponse {
                        direct_impact: Vec::new(),
                        indirect_impact: Vec::new(),
                        affected_tests: Vec::new(),
                        summary: ImpactSummary {
                            files_affected: 0,
                            breaking_changes: 0,
                            warnings: 0,
                        },
                    })
                }
            }
        };

        // the LSP request keeps the version 1 layout (heuristic dependents in `impacted`)
        let result = crate::domain::impact::analyze_impact_with(
            &self.graph,
            &self.query_engine,
            node_id,
            &params.analysis_type,
            false,
            None,
            None, // LSP doesn't have project slug
            crate::domain::impact::ImpactOptions { heuristic_in_impacted: true, ..Default::default() },
        )
        .await;

        // Convert domain impacted → LSP DirectImpact + AffectedTest
        let mut direct_impact: Vec<DirectImpact> = Vec::new();
        let mut affected_tests: Vec<AffectedTest> = Vec::new();

        for sym in &result.impacted {
            let uri = if sym.path.is_empty() {
                self.symbol_index
                    .find_file_for_node(sym.node_id.parse().unwrap_or_default())
                    .and_then(|p| p.to_str().map(|s| format!("file://{s}")))
                    .unwrap_or_default()
            } else {
                sym.path.clone()
            };

            if sym.is_test {
                affected_tests.push(AffectedTest {
                    uri: uri.clone(),
                    test_name: sym.name.clone(),
                });
            }

            direct_impact.push(DirectImpact {
                uri,
                range: Range {
                    start: Position {
                        line: sym.line_start.saturating_sub(1),
                        character: sym.col_start,
                    },
                    end: Position {
                        line: sym.line_end.saturating_sub(1),
                        character: sym.col_end,
                    },
                },
                impact_type: sym.impact_type.clone(),
                severity: sym.severity.clone(),
            });
        }

        // Convert domain indirect_impacted → LSP IndirectImpact
        let indirect_impact: Vec<IndirectImpact> = result
            .indirect_impacted
            .into_iter()
            .map(|i| IndirectImpact {
                uri: i.path,
                path: i.via_path,
                severity: i.severity,
            })
            .collect();

        Ok(ImpactAnalysisResponse {
            direct_impact,
            indirect_impact,
            affected_tests,
            summary: ImpactSummary {
                files_affected: result.files_affected,
                breaking_changes: result.breaking_changes,
                warnings: result.warnings,
            },
        })
    }
}

// ==========================================
// Parser Metrics Request
// ==========================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParserMetricsParams {
    pub language: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParserMetric {
    pub language: String,
    pub files_attempted: usize,
    pub files_succeeded: usize,
    pub files_failed: usize,
    pub total_entities: usize,
    pub total_relationships: usize,
    pub total_parse_time_ms: u64,
    pub avg_parse_time_ms: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricsTotals {
    pub files_attempted: usize,
    pub files_succeeded: usize,
    pub files_failed: usize,
    pub total_entities: usize,
    pub success_rate: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParserMetricsResponse {
    pub metrics: Vec<ParserMetric>,
    pub totals: MetricsTotals,
}

impl CodeGraphBackend {
    pub async fn handle_get_parser_metrics(
        &self,
        params: ParserMetricsParams,
    ) -> Result<ParserMetricsResponse> {
        let all_metrics = self.parsers.all_metrics();

        let metrics: Vec<ParserMetric> = all_metrics
            .into_iter()
            .filter(|(lang, _)| params.language.as_ref().is_none_or(|l| l == *lang))
            .map(|(language, m)| ParserMetric {
                language: language.to_string(),
                files_attempted: m.files_attempted,
                files_succeeded: m.files_succeeded,
                files_failed: m.files_failed,
                total_entities: m.total_entities,
                total_relationships: m.total_relationships,
                total_parse_time_ms: m.total_parse_time.as_millis() as u64,
                avg_parse_time_ms: if m.files_succeeded > 0 {
                    m.total_parse_time.as_millis() as u64 / m.files_succeeded as u64
                } else {
                    0
                },
            })
            .collect();

        let totals = MetricsTotals {
            files_attempted: metrics.iter().map(|m| m.files_attempted).sum(),
            files_succeeded: metrics.iter().map(|m| m.files_succeeded).sum(),
            files_failed: metrics.iter().map(|m| m.files_failed).sum(),
            total_entities: metrics.iter().map(|m| m.total_entities).sum(),
            success_rate: {
                let attempted: usize = metrics.iter().map(|m| m.files_attempted).sum();
                let succeeded: usize = metrics.iter().map(|m| m.files_succeeded).sum();
                if attempted > 0 {
                    succeeded as f64 / attempted as f64
                } else {
                    0.0
                }
            },
        };

        Ok(ParserMetricsResponse { metrics, totals })
    }
}

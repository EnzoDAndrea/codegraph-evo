// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Removes the test code.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Navigation-related helper functions.

use crate::backend::CodeGraphBackend;
use crate::domain::node_props;
use codegraph::NodeId;
use serde::{Deserialize, Serialize};
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::{Range, Url};

/// Request to get a node's location by ID.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetNodeLocationParams {
    pub node_id: String,
}

/// Response with node location.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeLocationResponse {
    pub uri: String,
    pub range: Range,
}

impl CodeGraphBackend {
    /// Get the location of a node by its ID.
    pub async fn handle_get_node_location(
        &self,
        params: GetNodeLocationParams,
    ) -> Result<Option<NodeLocationResponse>> {
        let node_id: NodeId = params
            .node_id
            .parse()
            .map_err(|_| tower_lsp::jsonrpc::Error::invalid_params("Invalid node ID"))?;

        let graph = self.graph.read().await;

        let node = match graph.get_node(node_id) {
            Ok(n) => n,
            Err(_) => return Ok(None),
        };

        let path = match node.properties.get_string("path") {
            Some(p) => p,
            None => return Ok(None),
        };

        let start_line: u32 = node_props::line_start(node).saturating_sub(1);

        let start_col: u32 = node_props::col_start_from_props(&node.properties);

        let end_line: u32 = node_props::line_end(node).saturating_sub(1);

        let end_col: u32 = node_props::col_end_from_props(&node.properties);

        let uri = Url::from_file_path(path)
            .map_err(|_| tower_lsp::jsonrpc::Error::invalid_params("Invalid path"))?;

        Ok(Some(NodeLocationResponse {
            uri: uri.to_string(),
            range: Range {
                start: tower_lsp::lsp_types::Position {
                    line: start_line,
                    character: start_col,
                },
                end: tower_lsp::lsp_types::Position {
                    line: end_line,
                    character: end_col,
                },
            },
        }))
    }
}

/// Request for workspace symbols.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSymbolsParams {
    pub query: Option<String>,
}

/// Symbol information for tree view.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub language: String,
    pub uri: String,
    pub range: Range,
    pub children: Option<Vec<SymbolInfo>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSymbolsResponse {
    pub symbols: Vec<SymbolInfo>,
}

/// Request for per-document CodeLens / hover stats.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentCodeLensParams {
    pub uri: String,
}

/// Graph-derived stats for one function/method, shown inline as a CodeLens and
/// on hover. Counts only; the editor formats them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeLensSymbol {
    pub name: String,
    /// 0-based start line (LSP convention), so the client anchors without math.
    pub line: u32,
    pub caller_count: u32,
    pub test_count: u32,
    pub complexity: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentCodeLensResponse {
    pub symbols: Vec<CodeLensSymbol>,
}

impl CodeGraphBackend {
    /// Get workspace symbols, optionally filtered by query.
    pub async fn handle_get_workspace_symbols(
        &self,
        params: WorkspaceSymbolsParams,
    ) -> Result<WorkspaceSymbolsResponse> {
        let graph = self.graph.read().await;

        let node_ids = if let Some(query) = &params.query {
            if query.is_empty() {
                // Return top-level symbols (modules, files)
                self.symbol_index.get_by_type("Module")
            } else {
                self.symbol_index.search_by_name(query)
            }
        } else {
            // Return all symbols (limited)
            let mut all = Vec::new();
            all.extend(self.symbol_index.get_by_type("Function"));
            all.extend(self.symbol_index.get_by_type("Class"));
            all.extend(self.symbol_index.get_by_type("Module"));
            all.truncate(100); // Limit results
            all
        };

        let mut symbols = Vec::new();

        for node_id in node_ids {
            if let Ok(node) = graph.get_node(node_id) {
                let name = node_props::name(node).to_string();
                let kind = format!("{:?}", node.node_type);
                let language = {
                    let l = node_props::language(node);
                    if l.is_empty() {
                        "unknown".to_string()
                    } else {
                        l.to_string()
                    }
                };
                let path = node_props::path(node).to_string();

                let start_line: u32 = node_props::line_start(node).saturating_sub(1);

                let start_col: u32 = node_props::col_start_from_props(&node.properties);

                let end_line: u32 = node_props::line_end(node).saturating_sub(1);

                let end_col: u32 = node_props::col_end_from_props(&node.properties);

                let uri = if !path.is_empty() {
                    Url::from_file_path(&path)
                        .map(|u| u.to_string())
                        .unwrap_or(path.clone())
                } else {
                    String::new()
                };

                symbols.push(SymbolInfo {
                    id: node_id.to_string(),
                    name,
                    kind,
                    language,
                    uri,
                    range: Range {
                        start: tower_lsp::lsp_types::Position {
                            line: start_line,
                            character: start_col,
                        },
                        end: tower_lsp::lsp_types::Position {
                            line: end_line,
                            character: end_col,
                        },
                    },
                    children: None,
                });
            }
        }

        Ok(WorkspaceSymbolsResponse { symbols })
    }

    /// Compute per-function CodeLens stats for a single document in one pass:
    /// caller count, test count, and cyclomatic complexity for every function
    /// or method symbol in the file. Batched so the editor issues one request
    /// per document rather than N per-symbol calls. Test functions are skipped
    /// (a CodeLens on a test is noise), and incoming callers are split into
    /// test vs non-test using the same rule as PR review.
    pub async fn handle_get_document_code_lens(
        &self,
        params: DocumentCodeLensParams,
    ) -> Result<DocumentCodeLensResponse> {
        let path = Url::parse(&params.uri)
            .ok()
            .and_then(|u| u.to_file_path().ok())
            .ok_or_else(|| tower_lsp::jsonrpc::Error::invalid_params("Invalid uri"))?;

        let graph = self.graph.read().await;
        let node_ids = self.symbol_index.get_file_symbols(&path);

        let mut symbols = Vec::new();
        for node_id in node_ids {
            let Ok(node) = graph.get_node(node_id) else {
                continue;
            };
            // Skip non-functions and test functions themselves - a CodeLens on
            // a test is noise. Use is_test_like (structural marker + name/path
            // heuristic) so languages without a structural test marker (e.g.
            // Python `test_*`) are skipped too, matching caller classification.
            if node.node_type != codegraph::NodeType::Function || node_props::is_test_like(node) {
                continue;
            }

            let mut caller_count = 0u32;
            let mut test_count = 0u32;
            // Only genuine call edges count - a raw incoming-neighbor scan also
            // returns the containing file/class `Contains` edge, which would
            // inflate every function by one. Mirror the canonical
            // `helpers::get_callers` Calls-edge filter, resolved during the
            // adjacency walk so a hub function costs one pass over its own
            // incoming edges rather than a pass over every caller's outgoing
            // edges - this runs on every document edit.
            if let Ok(callers) = graph.get_neighbors_by_edge_type(
                node_id,
                codegraph::Direction::Incoming,
                codegraph::EdgeType::Calls,
            ) {
                for caller_id in callers {
                    if let Ok(caller) = graph.get_node(caller_id) {
                        if node_props::is_test_like(caller) {
                            test_count += 1;
                        } else {
                            caller_count += 1;
                        }
                    }
                }
            }

            symbols.push(CodeLensSymbol {
                name: node_props::name(node).to_string(),
                line: node_props::line_start(node).saturating_sub(1),
                caller_count,
                test_count,
                complexity: node.properties.get_int("complexity").unwrap_or(0).max(0) as u32,
            });
        }

        Ok(DocumentCodeLensResponse { symbols })
    }
}

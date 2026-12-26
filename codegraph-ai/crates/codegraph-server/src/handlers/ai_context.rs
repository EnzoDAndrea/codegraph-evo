// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Removes the test code.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AI Context Provider — thin LSP adapter over domain::ai_context.

use crate::backend::CodeGraphBackend;
use crate::domain::ai_context::AiContextResult;
use serde::{Deserialize, Serialize};
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::{Position, Range, Url};

// ==========================================
// AI Context Request Types (public — used externally)
// ==========================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AIContextParams {
    pub uri: String,
    /// Line number (0-indexed) - used for MCP compatibility
    #[serde(default)]
    pub line: Option<u32>,
    /// Position for LSP compatibility
    #[serde(default)]
    pub position: Option<Position>,
    /// Context intent: "explain", "modify", "debug", "test"
    #[serde(alias = "context_type")]
    pub intent: Option<String>,
    pub max_tokens: Option<usize>,
}

/// Re-export domain result type as the LSP response type.
/// Both use the same serialization shape (camelCase JSON).
pub type AIContextResponse = AiContextResult;

/// Location info used by metrics and other handlers.
/// Uses tower_lsp Range type for compatibility with LSP location helpers.
#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LocationInfo {
    pub uri: String,
    pub range: Range,
}

// ==========================================
// LSP Handler (thin adapter)
// ==========================================

impl CodeGraphBackend {
    pub async fn handle_get_ai_context(
        &self,
        params: AIContextParams,
    ) -> Result<AIContextResponse> {
        let uri = Url::parse(&params.uri)
            .map_err(|_| tower_lsp::jsonrpc::Error::invalid_params("Invalid URI"))?;

        let path = uri
            .to_file_path()
            .map_err(|_| tower_lsp::jsonrpc::Error::invalid_params("Invalid file path"))?;

        let line = if let Some(l) = params.line {
            l
        } else if let Some(pos) = params.position {
            pos.line
        } else {
            0
        };

        let intent = params.intent.as_deref().unwrap_or("explain");
        let max_tokens = params.max_tokens.unwrap_or(4000);
        let path_str = path.to_string_lossy().to_string();

        let graph = self.graph.read().await;

        crate::domain::ai_context::get_ai_context(&graph, &path_str, line, intent, max_tokens)
            .ok_or_else(|| {
                tower_lsp::jsonrpc::Error::invalid_params(
                    "No symbols found in file. Try indexing the workspace first.",
                )
            })
    }
}

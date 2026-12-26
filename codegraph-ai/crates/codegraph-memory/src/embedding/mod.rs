// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds a Remote embedding backend selected by alias, makes
//   Embedder public, and adds query-embedding, concurrency, profile-digest and context-token hooks.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Embedding module for semantic search
//!
//! Supports configurable embedding models: Jina Code V2 (768d, code-aware) or BGE-Small (384d, fast).

mod engine;
mod fastembed_embed;
mod remote_embed;
mod static_embed;

pub use engine::VectorEngine;
pub use fastembed_embed::CodeGraphEmbeddingModel;
pub use remote_embed::RemoteConfig;

use crate::error::Result;
use std::path::PathBuf;

/// Pluggable embedding backend. The transformer path (fastembed/ONNX) and a
/// future static (lookup-table) path both implement this; `VectorEngine` holds a
/// `dyn Embedder` so the backend is swappable without touching callers.
pub trait Embedder: Send + Sync {
    fn embed(&self, text: &str) -> Result<Vec<f32>>;
    fn embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>>;
    /// A search query; models with task prefixes embed it
    /// differently from indexed documents.
    fn embed_query(&self, text: &str) -> Result<Vec<f32>> { self.embed(text) }
    fn dimension(&self) -> usize;
    fn model_name(&self) -> &str;
    /// requests the indexer may keep in flight at once. In-process models stay sequential (1): parallel
    /// calls would multiply their memory; a remote service sets its own bound.
    fn max_concurrency(&self) -> usize { 1 }
    /// Stable digest of the exact loaded artifacts and processing contract.
    /// None disables persistent reuse conservatively.
    fn profile_digest(&self) -> Option<&str> { None }
    /// the input length in tokens beyond which the model
    /// truncates or the service rejects an input; None when unbounded or unknown.
    fn context_tokens(&self) -> Option<usize> { None }
}

/// Selects which backend `VectorEngine` builds: the ONNX transformer path
/// (fastembed) or the static (model2vec) lookup path.
#[derive(Debug, Clone)]
pub enum EmbeddingBackend {
    /// ONNX transformer via fastembed (bge-small / jina-code-v2 / granite-97m).
    Fastembed(CodeGraphEmbeddingModel),
    /// Static model2vec model from a local directory (~100x faster indexing, no
    /// ONNX). The directory holds `config.json` + `tokenizer.json` +
    /// `model.safetensors`.
    Static(PathBuf),
    /// OpenAI-compatible embedding service (vLLM or `codegraph-embedding`) serving the
    /// model under an alias.
    Remote(RemoteConfig),
}

impl Default for EmbeddingBackend {
    fn default() -> Self {
        Self::Fastembed(CodeGraphEmbeddingModel::default())
    }
}

impl EmbeddingBackend {
    /// Parse a `--embedding-model` value. `static` selects the model2vec path,
    /// resolving the model directory from `CODEGRAPH_STATIC_MODEL` or the default
    /// `~/.codegraph/static_models/jina-code-static-256`. Unknown values fall
    /// back to bge-small.
    pub fn parse(s: &str) -> Self {
        // the names of the in-process models and `graph-only` keep their
        // meaning; any other value with an embedding service is the alias it serves;
        // `embeddings_small` without a service fails at load (no silent in-process model).
        let known = matches!(
            s,
            "graph-only" | "bge-small" | "jina-code-v2" | "granite-97m" | "granite"
                | "granite-97m-multilingual-r2" | "static" | "static-code" | "model2vec"
        );
        if !known {
            if let Some(config) = RemoteConfig::from_env(s) {
                return Self::Remote(config);
            }
            if s == "embeddings_small" {
                return Self::Remote(RemoteConfig::without_service(s));
            }
        }
        match s {
            "static" | "static-code" | "model2vec" => Self::Static(default_static_model_dir()),
            "jina-code-v2" => Self::Fastembed(CodeGraphEmbeddingModel::JinaCodeV2),
            "granite-97m" | "granite" | "granite-97m-multilingual-r2" => {
                Self::Fastembed(CodeGraphEmbeddingModel::Granite97mMultilingualR2)
            }
            _ => Self::Fastembed(CodeGraphEmbeddingModel::BgeSmall),
        }
    }

    /// Human-readable name for logging.
    pub fn display_name(&self) -> String {
        match self {
            Self::Fastembed(m) => m.display_name().to_string(),
            Self::Static(dir) => format!(
                "static:{} (model2vec)",
                dir.file_name().and_then(|s| s.to_str()).unwrap_or("model")
            ),
            Self::Remote(config) => format!("{} (embedding service)", config.model),
        }
    }

    /// Short, stable tag for telemetry / adoption grouping.
    pub fn telemetry_id(&self) -> &'static str {
        match self {
            Self::Static(_) => "static",
            // the served alias is the model id of the index and
            // of its ACK
            Self::Remote(config) if config.model == "embeddings_small" => "embeddings_small",
            Self::Remote(_) => "remote",
            Self::Fastembed(CodeGraphEmbeddingModel::BgeSmall) => "bge-small",
            Self::Fastembed(CodeGraphEmbeddingModel::JinaCodeV2) => "jina-code-v2",
            Self::Fastembed(CodeGraphEmbeddingModel::Granite97mMultilingualR2) => "granite-97m",
        }
    }
}

/// Resolve the static-model directory: `CODEGRAPH_STATIC_MODEL` env override,
/// else `~/.codegraph/static_models/jina-code-static-256`.
fn default_static_model_dir() -> PathBuf {
    if let Ok(p) = std::env::var("CODEGRAPH_STATIC_MODEL") {
        return PathBuf::from(p);
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home)
        .join(".codegraph")
        .join("static_models")
        .join("jina-code-static-256")
}

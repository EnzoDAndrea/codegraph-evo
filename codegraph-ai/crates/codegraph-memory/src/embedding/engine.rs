// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds a remote backend, with_embedder, profile digest, context
//   tokens, concurrency, uncached batch embedding with a count check, and a cached embed_query.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Vector embedding engine
//!
//! High-level API for generating and caching embeddings.

use super::fastembed_embed::{CodeGraphEmbeddingModel, FastembedEmbedding};
use super::{Embedder, EmbeddingBackend};
use crate::error::Result;
use dashmap::DashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Vector embedding engine with caching
///
/// Wraps fastembed with a configurable model and DashMap cache for efficient repeated lookups.
pub struct VectorEngine {
    model: Arc<dyn Embedder>,
    cache: DashMap<String, Vec<f32>>,
    dimension: usize,
}

impl VectorEngine {
    /// Create VectorEngine with the default model (Jina Code V2)
    pub fn new(_extension_path: Option<&Path>) -> Result<Self> {
        Self::with_model(default_cache_dir(), CodeGraphEmbeddingModel::default())
    }

    /// Create VectorEngine with a specific embedding model
    pub fn with_model(cache_dir: PathBuf, model_type: CodeGraphEmbeddingModel) -> Result<Self> {
        let model = FastembedEmbedding::new(cache_dir, model_type)?;
        let dimension = model.dimension();

        log::info!(
            "VectorEngine ready ({}, {}d)",
            model_type.display_name(),
            dimension
        );

        Ok(Self {
            model: Arc::new(model),
            cache: DashMap::new(),
            dimension,
        })
    }

    /// Create a VectorEngine backed by a static (lookup-table) model loaded from
    /// a model2vec-format directory (`config.json` + `tokenizer.json` +
    /// `model.safetensors`). No ONNX — the fast indexing path.
    pub fn with_static_model(model_dir: &Path) -> Result<Self> {
        let model = super::static_embed::StaticEmbedding::from_pretrained(model_dir)?;
        let dimension = model.dimension();
        log::info!(
            "VectorEngine ready ({}, {}d, static)",
            model.model_name(),
            dimension
        );
        Ok(Self {
            model: Arc::new(model),
            cache: DashMap::new(),
            dimension,
        })
    }

    /// Build a VectorEngine from an `EmbeddingBackend` selection — the ONNX
    /// fastembed path or the static model2vec path.
    pub fn from_backend(cache_dir: PathBuf, backend: &EmbeddingBackend) -> Result<Self> {
        match backend {
            EmbeddingBackend::Fastembed(model) => Self::with_model(cache_dir, *model),
            EmbeddingBackend::Static(dir) => Self::with_static_model(dir),
            EmbeddingBackend::Remote(config) => {
                Ok(Self::with_embedder(Arc::new(super::remote_embed::RemoteEmbedding::connect(config.clone())?)))
            }
        }
    }

    /// Build from a backend; an unverified profile disables persistent cache hits.
    pub fn with_embedder(model: Arc<dyn Embedder>) -> Self {
        Self { dimension: model.dimension(), model, cache: DashMap::new() }
    }

    pub fn profile_digest(&self) -> Option<&str> { self.model.profile_digest() }

    /// the model's input context in tokens, when bounded (see [`Embedder::context_tokens`]).
    pub fn context_tokens(&self) -> Option<usize> { self.model.context_tokens() }

    /// Full rebuild must bypass the volatile cache as well.
    /// requests the indexer may keep in flight (1 for in-process models).
    pub fn concurrency(&self) -> usize {
        self.model.max_concurrency().max(1)
    }

    pub fn embed_batch_uncached(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let vectors = self.model.embed_batch(texts)?;
        if vectors.len() != texts.len() {
            return Err(crate::error::MemoryError::embedding("Embedding batch cardinality mismatch"));
        }
        Ok(vectors)
    }

    /// Generate embedding with caching
    pub fn embed(&self, text: &str) -> Result<Vec<f32>> {
        // Check cache first
        if let Some(cached) = self.cache.get(text) {
            return Ok(cached.clone());
        }

        // Generate and cache
        let embedding = self.model.embed(text)?;
        self.cache.insert(text.to_string(), embedding.clone());
        Ok(embedding)
    }

    /// Embed a search query (task prefix of the model), cached
    /// apart from documents.
    pub fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        let key = format!("\u{0}query\u{0}{text}");
        if let Some(cached) = self.cache.get(&key) {
            return Ok(cached.clone());
        }
        let embedding = self.model.embed_query(text)?;
        self.cache.insert(key, embedding.clone());
        Ok(embedding)
    }

    /// Batch embed with caching
    pub fn embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        // Check cache for all texts
        let mut results: Vec<Option<Vec<f32>>> = texts
            .iter()
            .map(|text| self.cache.get(*text).map(|v| v.clone()))
            .collect();

        // Find uncached texts
        let uncached: Vec<(usize, &str)> = results
            .iter()
            .enumerate()
            .filter(|(_, cached)| cached.is_none())
            .map(|(i, _)| (i, texts[i]))
            .collect();

        if uncached.is_empty() {
            return Ok(results.into_iter().flatten().collect());
        }

        // Batch embed uncached texts
        let uncached_texts: Vec<&str> = uncached.iter().map(|(_, t)| *t).collect();
        let new_embeddings = self.embed_batch_uncached(&uncached_texts)?;

        // Update cache and results
        for ((idx, text), emb) in uncached.iter().zip(new_embeddings.into_iter()) {
            self.cache.insert(text.to_string(), emb.clone());
            results[*idx] = Some(emb);
        }

        Ok(results.into_iter().flatten().collect())
    }

    /// Cosine similarity between two embeddings
    pub fn similarity(&self, a: &[f32], b: &[f32]) -> f32 {
        if a.len() != b.len() {
            return 0.0;
        }
        let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
        let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm_a == 0.0 || norm_b == 0.0 {
            0.0
        } else {
            dot / (norm_a * norm_b)
        }
    }

    /// Get embedding dimension
    pub fn dimension(&self) -> usize {
        self.dimension
    }

    /// Get model display name (e.g. "Jina Code V2 (768d)")
    pub fn model_name(&self) -> &str {
        self.model.model_name()
    }

    /// Get cache size
    pub fn cache_size(&self) -> usize {
        self.cache.len()
    }

    /// Clear the cache
    pub fn clear_cache(&self) {
        self.cache.clear();
    }
}

/// Default cache directory for fastembed models
fn default_cache_dir() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home)
        .join(".codegraph")
        .join("fastembed_cache")
}

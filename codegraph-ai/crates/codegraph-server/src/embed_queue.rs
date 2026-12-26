// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Makes the embedding worker take the shared workspace mutation
//   lock, and adds workspace-root tracking and a mutation guard accessor.
//! Debounced, batched background re-embedding for on-demand indexing.
//!
//! On-demand index paths (did_open / did_change / the file watcher) enqueue the
//! files they touch here instead of embedding inline. A single background task
//! coalesces a burst of edits into one batch per debounce window, re-embeds each
//! file's symbols, prunes vectors orphaned by re-parsing, and persists the result.
//!
//! Embedding is RAM-gated for free: [`QueryEngine::update_file_vectors`] no-ops
//! when no vector engine is loaded (e.g. the low-memory startup gate fired), so a
//! burst of opens on a constrained machine can never trigger an OOM here.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, RwLock};

use crate::ai_query::QueryEngine;

/// How long to wait for more files before flushing a batch.
const DEBOUNCE: Duration = Duration::from_millis(500);

/// Upper bound on a single batch so a sustained edit storm still makes progress.
const MAX_BATCH: usize = 256;

/// When to embed a file's symbols after (re)indexing it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EmbedMode {
    /// Embed synchronously before returning (used on save — the durable event).
    Now,
    /// Hand off to the debounced background queue (used on open / change / watch).
    Enqueue,
    /// Do not embed (semantic search will lag until the next save / reindex).
    Skip,
}

/// Background re-embedding queue. Cheap to clone (holds `Arc`s); clone freely to
/// hand a handle to the watcher and the LSP backend.
#[derive(Clone)]
pub struct EmbedQueue {
    tx: mpsc::UnboundedSender<PathBuf>,
    /// Project slug for persistence; empty until set during initialize.
    slug: Arc<RwLock<String>>,
    workspace_root: Arc<RwLock<Option<PathBuf>>>,
}

impl EmbedQueue {
    /// Start the background worker and return a handle.
    ///
    /// The worker is only spawned when a Tokio runtime is active (always true for
    /// the running server). Constructed without a runtime — e.g. a synchronous
    /// test constructor — the queue is inert: `enqueue` becomes a no-op.
    pub fn new(query_engine: Arc<QueryEngine>) -> Self {
        let (tx, rx) = mpsc::unbounded_channel::<PathBuf>();
        let slug = Arc::new(RwLock::new(String::new()));
        let workspace_root = Arc::new(RwLock::new(None));

        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(Self::worker(query_engine, rx, Arc::clone(&slug), Arc::clone(&workspace_root)));
            }
            Err(_) => {
                tracing::debug!("[EmbedQueue] no Tokio runtime at construction; queue inert");
            }
        }

        Self { tx, slug, workspace_root }
    }

    /// Background loop: coalesce a debounce window of files, re-embed, prune, persist.
    async fn worker(
        query_engine: Arc<QueryEngine>,
        mut rx: mpsc::UnboundedReceiver<PathBuf>,
        slug: Arc<RwLock<String>>,
        workspace_root: Arc<RwLock<Option<PathBuf>>>,
    ) {
        loop {
            // Block until the first file of a new batch arrives.
            let first = match rx.recv().await {
                Some(p) => p,
                None => break, // all senders dropped — shut down
            };

            let mut pending: HashSet<PathBuf> = HashSet::new();
            pending.insert(first);

            // Coalesce additional files within a fixed debounce window.
            let deadline = tokio::time::Instant::now() + DEBOUNCE;
            let mut closed = false;
            loop {
                match tokio::time::timeout_at(deadline, rx.recv()).await {
                    Ok(Some(p)) => {
                        pending.insert(p);
                        if pending.len() >= MAX_BATCH {
                            break;
                        }
                    }
                    Ok(None) => {
                        closed = true;
                        break;
                    }
                    Err(_) => break, // debounce window elapsed
                }
            }

            let root = workspace_root.read().await.clone();
            let _guard = match root {
                Some(root) => match crate::index_operation::mutation_lock(&root).await {
                    Ok(guard) => Some(guard),
                    Err(code) => {
                        tracing::warn!("{}", code);
                        continue;
                    }
                },
                None => None,
            };
            let count = pending.len();
            for path in &pending {
                query_engine
                    .update_file_vectors(&path.to_string_lossy())
                    .await;
            }
            // Re-parsing reassigns node IDs; drop vectors whose node is gone.
            query_engine.prune_orphan_vectors().await;

            let slug = slug.read().await.clone();
            if !slug.is_empty() {
                if let Err(e) = query_engine.save_symbol_vectors(&slug).await {
                    tracing::warn!("[EmbedQueue] failed to persist vectors: {}", e);
                }
            }
            tracing::debug!("[EmbedQueue] re-embedded {} file(s)", count);

            if closed {
                break;
            }
        }
    }

    /// Set the project slug used to persist vectors after a flush.
    pub async fn set_slug(&self, slug: String) {
        *self.slug.write().await = slug;
    }

    pub async fn set_workspace_root(&self, root: PathBuf) {
        *self.workspace_root.write().await = Some(root);
    }

    pub(crate) async fn mutation_guard(&self) -> Result<Option<std::fs::File>, &'static str> {
        let root = self.workspace_root.read().await.clone();
        match root {
            Some(root) => crate::index_operation::mutation_lock(&root).await.map(Some),
            None => Ok(None),
        }
    }

    /// Queue a file for background re-embedding. Cheap and non-blocking.
    pub fn enqueue(&self, path: PathBuf) {
        // Send only fails if the worker has shut down; nothing to do then.
        let _ = self.tx.send(path);
    }
}

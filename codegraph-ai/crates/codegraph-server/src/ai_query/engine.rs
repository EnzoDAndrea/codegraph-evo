// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Reworks the query engine: adds cached and per-child embeddings
//   with memory-aware parallelism, an explore module, lexical grep-file support and lookup/evidence helpers, and
//   extends its tests.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AI Query Engine
//!
//! Main query engine that provides fast, composable query primitives for AI agents.
//! Integrates with CodeGraph for graph-based code intelligence.

use super::embed_children;
use super::embedding_cache::{self, Entry};
use super::primitives::{
    truncate_string, CallInfo, ClusterMember, ClusterResult, DetailedSymbolInfo, DuplicatePair,
    DuplicateResult, EntryPoint, EntryType, ImplementorInfo, ImportMatchMode, ImportSearchOptions,
    SearchOptions, SignaturePattern, StructuralComparison, SymbolCluster, SymbolComparison,
    SymbolInfo, SymbolLocation, SymbolMatch, SymbolSearchResult, SymbolType, TraversalDirection,
    TraversalFilter, TraversalNode, MAX_SIGNATURE_LENGTH,
};
use super::similarity::{first_k, Probe};
use super::text_index::{TextIndex, TextIndexBuilder};
use crate::domain::{evidence, node_props};
use codegraph::{CodeGraph, Direction, EdgeType, NodeId, NodeType};
use codegraph_memory::VectorEngine;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::RwLock;

#[path = "explore.rs"]
mod explore;

/// Weight for BM25 score in hybrid search (0-1)
const BM25_WEIGHT: f32 = 0.4;
/// Weight for semantic similarity score in hybrid search (0-1)
const SEMANTIC_WEIGHT: f32 = 0.6;
/// files listed in `lexicalFiles` (the first page of grep a person would read).
const GREP_FILES: usize = 10;

/// AI Query Engine for fast code exploration.
pub struct QueryEngine {
    /// Reference to the code graph
    graph: Arc<RwLock<CodeGraph>>,
    /// Text index for fast symbol search
    text_index: Arc<RwLock<Arc<TextIndex>>>,
    /// documentation and source words of the symbols
    coverage_index: RwLock<Arc<super::coverage::CoverageIndex>>,
    /// whole-file lexical index (every language)
    lexical_files: RwLock<Arc<super::lexical_files::FileLexIndex>>,
    explore_view: RwLock<Arc<explore::ExploreView>>,
    /// Import index: library name -> importing files
    import_index: Arc<RwLock<BTreeMap<String, Vec<NodeId>>>>,
    /// Caller index: function -> list of callers
    caller_index: Arc<RwLock<HashMap<NodeId, Vec<NodeId>>>>,
    /// Callee index: function -> list of callees
    callee_index: Arc<RwLock<HashMap<NodeId, Vec<NodeId>>>>,
    /// Shared vector engine for semantic embedding (set after memory init)
    vector_engine: Arc<RwLock<Option<Arc<VectorEngine>>>>,
    /// Symbol embeddings: NodeId -> 768-dim vector (Jina Code V2)
    symbol_vectors: Arc<RwLock<HashMap<NodeId, Vec<f32>>>>,
    /// the child vectors of the symbols whose whole text the parent
    /// vector does not cover, in block order.
    child_vectors: Arc<RwLock<HashMap<NodeId, Vec<Vec<f32>>>>>,
    /// Symbol text used for embedding (for rebuilding)
    symbol_texts: Arc<RwLock<HashMap<NodeId, String>>>,
    embedding_lock: tokio::sync::Mutex<()>,
    cache_plan: RwLock<Option<(String, HashSet<Vec<u8>>)>>,
    completed_profile: RwLock<Option<String>>,
    vectors_verified: std::sync::atomic::AtomicBool,
    /// (expected, persisted) profile digests of the last
    /// `load_symbol_vectors` refused for a profile mismatch; `None` otherwise.
    profile_mismatch: std::sync::Mutex<Option<(Option<String>, Option<String>)>>,
    /// Embed full function body (true) or just name+signature (false, default)
    full_body_embedding: std::sync::atomic::AtomicBool,
    /// Prepend split-identifier words to the embed text (helps static
    /// embedders; off by default to leave the transformer path unchanged).
    split_identifiers: std::sync::atomic::AtomicBool,
}

/// Max characters of function body for full-body embedding.
/// ~512 tokens ≈ first 40-50 lines of code.
const FULL_BODY_MAX_CHARS: usize = 2048;

/// the `k` best-scored nodes (score descending, NodeId ascending on ties), with an
/// O(n) selection followed by a sort of the k selected only.
pub(super) fn top_k_scores(scores: &HashMap<NodeId, f32>, k: usize) -> Vec<NodeId> {
    let order = |a: &(NodeId, f32), b: &(NodeId, f32)| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0));
    first_k(scores.iter().map(|(id, score)| (*id, *score)).collect(), k, order).into_iter().map(|(id, _)| id).collect()
}

/// What one embedded text is for: the parent vector of a symbol, or one of its children.
#[derive(Clone, Copy)]
enum EmbedTarget {
    Parent(NodeId),
    Child(NodeId, usize),
}

/// The vectors of one embedding pass: parents, and children by block index.
struct VectorSet {
    parents: HashMap<NodeId, Vec<f32>>,
    children: HashMap<NodeId, Vec<Option<Vec<f32>>>>,
}

impl VectorSet {
    fn insert(&mut self, target: EmbedTarget, vector: Vec<f32>) {
        match target {
            EmbedTarget::Parent(id) => {
                self.parents.insert(id, vector);
            }
            EmbedTarget::Child(id, index) => {
                if let Some(slot) = self.children.get_mut(&id).and_then(|blocks| blocks.get_mut(index)) {
                    *slot = Some(vector);
                }
            }
        }
    }

    /// The symbols whose children all have vectors.
    fn complete_children(&self) -> HashMap<NodeId, Vec<Vec<f32>>> {
        self.children
            .iter()
            .filter_map(|(id, blocks)| blocks.iter().cloned().collect::<Option<Vec<_>>>().map(|v| (*id, v)))
            .collect()
    }

    /// The vectors of `targets`; a symbol's children only when the last of them has come.
    fn only(&self, targets: &[EmbedTarget]) -> (HashMap<NodeId, Vec<f32>>, HashMap<NodeId, Vec<Vec<f32>>>) {
        let (mut parents, mut children) = (HashMap::new(), HashMap::new());
        for target in targets {
            match target {
                EmbedTarget::Parent(id) => {
                    parents.extend(self.parents.get(id).map(|vector| (*id, vector.clone())));
                }
                EmbedTarget::Child(id, _) if !children.contains_key(id) => {
                    let blocks = self.children.get(id).and_then(|blocks| blocks.iter().cloned().collect::<Option<Vec<_>>>());
                    children.extend(blocks.map(|blocks| (*id, blocks)));
                }
                EmbedTarget::Child(..) => {}
            }
        }
        (parents, children)
    }
}

/// Persist accumulated vectors at least every this many symbols during a
/// checkpointed embed run, so an OOM-kill mid-marathon (telemetry: linux
/// SIGKILL ~25 min into a big first index) loses minutes, not the run.
const EMBED_CHECKPOINT_SYMBOLS: usize = 20_000;

/// Available-RAM floor (MB). Below it the embed loop halves the ONNX batch
/// and forces a checkpoint — degrade to slow instead of being OOM-killed.
const EMBED_LOW_MEM_MB: u64 = 1_536;

/// How often (in chunks) the embed loop polls available memory.
const EMBED_MEM_CHECK_CHUNKS: usize = 25;

/// Available system memory in MB, for the embed loop's backpressure check.
fn available_memory_mb() -> u64 {
    use sysinfo::System;
    let mut sys = System::new();
    sys.refresh_memory();
    let host = sys.available_memory() / (1024 * 1024);
    #[cfg(target_os = "linux")]
    {
        let read = |file| std::fs::read_to_string(file).ok()?.trim().parse::<u64>().ok();
        if let (Some(limit), Some(used)) = (read("/sys/fs/cgroup/memory.max"), read("/sys/fs/cgroup/memory.current")) {
            // the page cache on the inactive list is reclaimed before an OOM kill
            let reclaimable = std::fs::read_to_string("/sys/fs/cgroup/memory.stat").ok().as_deref().and_then(inactive_file).unwrap_or(0);
            return memory_headroom(host, limit, used.saturating_sub(reclaimable));
        }
    }
    host
}

/// The `inactive_file` bytes of a cgroup v2 `memory.stat`.
#[cfg(any(test, target_os = "linux"))]
fn inactive_file(stat: &str) -> Option<u64> {
    stat.lines().find_map(|line| line.strip_prefix("inactive_file "))?.trim().parse().ok()
}

#[cfg(any(test, target_os = "linux"))]
fn memory_headroom(host_mb: u64, limit: u64, used: u64) -> u64 {
    // Zero denotes an unknown reading to the adaptive scheduler.
    let remaining = (limit.saturating_sub(used) / (1024 * 1024)).max(1);
    if host_mb == 0 { remaining } else { host_mb.min(remaining) }
}

/// Whether an available-memory reading counts as real pressure for the embed
/// loop. A 0 MB reading is a detection failure, not genuine pressure — some
/// macOS `sysinfo` versions report 0 available because reclaimable memory is
/// not counted as free (issue #13) — so it must not ratchet the batch size
/// down or force checkpoints.
fn embed_memory_pressured(avail_mb: u64) -> bool {
    avail_mb > 0 && avail_mb < EMBED_LOW_MEM_MB
}

// A zero reading is unknown. Keep the configured ceiling and never
// increase parallelism just because memory is scarce.
fn embedding_parallelism(configured: usize, available_mb: u64) -> usize {
    match available_mb {
        1..=2048 => 1,
        2049..=4096 => (configured / 2).max(1),
        _ => configured.max(1),
    }
}

/// Split an identifier into camelCase/snake_case words (deduped, lowercased),
/// reusing the BM25 tokenizer: `getUserById` -> "get user by id".
fn split_identifier_words(name: &str) -> String {
    let mut seen = std::collections::HashSet::new();
    super::text_index::tokenize(name)
        .into_iter()
        .filter(|t| seen.insert(t.clone()))
        .collect::<Vec<_>>()
        .join(" ")
}

impl QueryEngine {
    /// Create a new query engine with the given graph.
    pub fn new(graph: Arc<RwLock<CodeGraph>>) -> Self {
        Self {
            graph,
            text_index: Arc::new(RwLock::new(Arc::new(TextIndex::new()))),
            coverage_index: RwLock::new(Arc::new(super::coverage::CoverageIndex::default())),
            lexical_files: RwLock::new(Arc::new(super::lexical_files::FileLexIndex::default())),
            explore_view: RwLock::new(Arc::new(explore::ExploreView::default())),
            import_index: Arc::new(RwLock::new(BTreeMap::new())),
            caller_index: Arc::new(RwLock::new(HashMap::new())),
            callee_index: Arc::new(RwLock::new(HashMap::new())),
            vector_engine: Arc::new(RwLock::new(None)),
            symbol_vectors: Arc::new(RwLock::new(HashMap::new())),
            child_vectors: Arc::new(RwLock::new(HashMap::new())),
            symbol_texts: Arc::new(RwLock::new(HashMap::new())),
            embedding_lock: tokio::sync::Mutex::new(()),
            cache_plan: RwLock::new(None),
            completed_profile: RwLock::new(None),
            vectors_verified: std::sync::atomic::AtomicBool::new(false),
            profile_mismatch: std::sync::Mutex::new(None),
            full_body_embedding: std::sync::atomic::AtomicBool::new(true),
            split_identifiers: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Enable or disable full-body embedding mode.
    pub fn set_full_body_embedding(&self, enabled: bool) {
        self.full_body_embedding
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// Enable or disable prepending split-identifier words to the embed text.
    /// Helps static (lookup-table) embedders; off by default.
    pub fn set_split_identifiers(&self, enabled: bool) {
        self.split_identifiers
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// Build the embedding text for a symbol node.
    /// In signature mode: "name: signature — docstring"
    /// In full-body mode: "name: signature\n<truncated source body>"
    /// Also returns the bytes of source body the text includes (coverage).
    fn build_embed_text_parts(
        node: &codegraph::Node,
        node_id: NodeId,
        name: &str,
        full_body: bool,
        split_identifiers: bool,
        graph: &CodeGraph,
    ) -> (String, usize) {
        let signature = node.properties.get_string("signature").unwrap_or("");
        let docstring = node.properties.get_string("doc").unwrap_or("");

        // Base: name + signature + docstring (always included)
        let base = if !docstring.is_empty() && !signature.is_empty() {
            format!("{name}: {signature} — {docstring}")
        } else if !signature.is_empty() {
            format!("{name}: {signature}")
        } else if !docstring.is_empty() {
            format!("{name} — {docstring}")
        } else {
            name.to_string()
        };

        // Prepend the camelCase/snake_case-split form of the name when enabled.
        // Static (lookup-table) embedders can't subword-recover `authenticateUser`
        // from one rare token; the split words ("authenticate user") are their
        // strongest signal, front-loaded so they survive truncation.
        let base = if split_identifiers {
            let words = split_identifier_words(name);
            if words.is_empty() || words == name.to_lowercase() {
                base
            } else {
                format!("{words} {base}")
            }
        } else {
            base
        };

        if !full_body {
            return (base, 0);
        }

        // Full-body: prefer body_prefix from graph (captured at parse time, no disk I/O)
        // Fall back to disk read only if body_prefix is not available
        let body_text = node
            .properties
            .get_string("body_prefix")
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .or_else(|| crate::domain::source_code::get_symbol_source(graph, node_id));

        match body_text {
            Some(body) if body.len() > base.len() + 10 => {
                // UTF-8-safe truncation: a raw `&body[..FULL_BODY_MAX_CHARS]`
                // panics when byte FULL_BODY_MAX_CHARS lands inside a multi-byte
                // char (CJK comment, accented identifier, emoji in a literal).
                // That panic was the `utf8_parse` crash seen in telemetry during
                // the post-ONNX embedding phase. The helper walks back to the
                // nearest char boundary.
                let truncated =
                    codegraph_parser_api::truncate_at_char_boundary(&body, FULL_BODY_MAX_CHARS);
                (format!("{base}\n{truncated}"), truncated.len())
            }
            _ => (base, 0), // fallback to signature mode if source unavailable
        }
    }

    /// Number of symbols that have been indexed (for logging).
    pub async fn symbol_count(&self) -> usize {
        let graph = self.graph.read().await;
        graph
            .iter_nodes()
            .filter(|(_, n)| {
                matches!(
                    n.node_type,
                    NodeType::Function
                        | NodeType::Class
                        | NodeType::Variable
                        | NodeType::Interface
                        | NodeType::Type
                )
            })
            .count()
    }

    /// Build indexes from the current graph state.
    /// Should be called after initial parsing or reindexing.
    pub(crate) fn candidate_returns(&self) -> Arc<crate::domain::candidate::Returns> {
        self.explore_view.try_read().map(|view| Arc::clone(&view.returns)).unwrap_or_default()
    }

    pub async fn build_indexes(&self) {
        let graph = self.graph.read().await;

        // Build text index
        let mut text_builder = TextIndexBuilder::new();
        let mut import_map: BTreeMap<String, Vec<NodeId>> = BTreeMap::new();
        let mut caller_map: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
        let mut callee_map: HashMap<NodeId, Vec<NodeId>> = HashMap::new();

        // every list below is filled by file, line and node, the same at every start
        let ordered = node_props::in_location_order(graph.iter_nodes());
        for &(node_id, node) in &ordered {
            let name = node_props::name(node).to_string();
            let docstring = node.properties.get_string("doc").map(|s| s.to_string());

            // Add to text index; enum variants are reached through edges, not searched
            if node.node_type != NodeType::EnumVariant {
                text_builder.add_document(node_id, &name, docstring.as_deref(), &[]);
            }
            // `SourceProvider._` is also found as `_` (symbols only).
            if matches!(node.node_type, NodeType::Function | NodeType::Class | NodeType::Variable | NodeType::Interface | NodeType::Type) {
                if let Some(segment) = evidence::name_last_segment(&name, node.properties.get_string("qualified_name")) {
                    text_builder.add_exact_name(node_id, segment);
                }
            }

            // Build import index from Imports edges
            if let Ok(neighbors) = graph.get_neighbors(node_id, Direction::Outgoing) {
                for neighbor_id in neighbors {
                    if let Ok(edges) = graph.get_edges_between(node_id, neighbor_id) {
                        for edge_id in edges {
                            if let Ok(edge) = graph.get_edge(edge_id) {
                                match edge.edge_type {
                                    EdgeType::Imports => {
                                        // Get the imported module name
                                        if let Ok(target_node) = graph.get_node(neighbor_id) {
                                            let module_name =
                                                node_props::name(target_node).to_string();
                                            if !module_name.is_empty() {
                                                import_map
                                                    .entry(module_name)
                                                    .or_default()
                                                    .push(node_id);
                                            }
                                        }
                                    }
                                    EdgeType::Calls => {
                                        // Build caller/callee indexes
                                        callee_map.entry(node_id).or_default().push(neighbor_id);
                                        caller_map.entry(neighbor_id).or_default().push(node_id);
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
        }

        // the callers are already in order (they are the outer loop); the callees by their own place
        let place: HashMap<NodeId, usize> = ordered.iter().enumerate().map(|(place, (id, _))| (*id, place)).collect();
        for callees in callee_map.values_mut() {
            callees.sort_by_key(|id| place.get(id).copied());
        }
        drop((place, ordered));

        // ready before the first question
        crate::domain::lookup::Lookup::of(&graph);

        // Store built indexes
        let text = Arc::new(text_builder.build());
        let view = explore::ExploreView::build(self, &graph, Arc::clone(&text));
        let coverage = Arc::new(super::coverage::CoverageIndex::build(&graph));
        let lexical = Arc::new(super::lexical_files::FileLexIndex::build(&graph));
        *self.text_index.write().await = text;
        *self.coverage_index.write().await = coverage;
        *self.lexical_files.write().await = lexical;
        *self.explore_view.write().await = Arc::new(view);
        *self.import_index.write().await = import_map;
        *self.caller_index.write().await = caller_map;
        *self.callee_index.write().await = callee_map;
    }

    /// Set the shared vector engine for semantic search.
    /// Called after MemoryManager initialization provides the engine.
    pub async fn set_vector_engine(&self, engine: Arc<VectorEngine>) {
        *self.vector_engine.write().await = Some(engine);
    }

    /// drop a vector engine whose profile does not match the
    /// served generation, so a later attempt can identify the service again.
    pub async fn clear_vector_engine(&self) {
        *self.vector_engine.write().await = None;
    }

    /// Expected and persisted profile digests of the last vector load refused for a profile
    /// mismatch; digests only, never texts or credentials.
    pub fn last_profile_mismatch(&self) -> Option<(Option<String>, Option<String>)> {
        self.profile_mismatch.lock().map(|value| value.clone()).unwrap_or(None)
    }

    /// Build symbol embedding vectors for semantic search.
    /// Requires vector_engine to be set first. Embeds name + signature + docstring
    /// for each symbol in batch for efficiency.
    pub async fn build_symbol_vectors(&self) {
        self.build_symbol_vectors_checkpointed(None).await;
    }

    /// Like [`Self::build_symbol_vectors`], with crash resilience for marathon
    /// first-index runs (telemetry: linux OOM-kills ~25 min into embedding,
    /// losing the whole run because the only save happened at the very end):
    /// - with a `slug`, persists accumulated vectors every
    ///   [`EMBED_CHECKPOINT_SYMBOLS`] symbols (status `partial:N`), so a kill
    ///   loses minutes and the next start resumes via
    ///   [`Self::embed_missing_symbols`];
    /// - polls available RAM every [`EMBED_MEM_CHECK_CHUNKS`] chunks; under
    ///   [`EMBED_LOW_MEM_MB`] it halves the ONNX batch and forces a
    ///   checkpoint — degrade to slow instead of being OOM-killed.
    pub async fn build_symbol_vectors_checkpointed(&self, slug: Option<&str>) {
        let _embedding_guard = self.embedding_lock.lock().await;
        self.build_symbol_vectors_unlocked(slug).await;
    }

    async fn build_symbol_vectors_unlocked(&self, slug: Option<&str>) {
        if let Err(error) = self.delta_vectors_unlocked(slug, false).await {
            tracing::error!("[QueryEngine] Embedding refresh failed: {error}");
        }
    }

    /// The contract of the embedded texts, part of the vector profile: the parent text
    /// (`symbol-text-v1`) and, with full bodies, the children.
    fn text_contract(full_body: bool, split: bool) -> String {
        let parent = format!("symbol-text-v1;full={full_body};split={split};max={FULL_BODY_MAX_CHARS}");
        if full_body { format!("{parent};{}", embed_children::CONTRACT) } else { parent }
    }

    /// the child texts of the embeddable symbols whose whole text
    /// (header, docstring, own source lines) the parent text does not cover. `parents` holds,
    /// per symbol, its parent text and the source body bytes that text includes. The source is
    /// the indexed file, read once per file as the indexer reads it; the files it cannot read
    /// (their symbols keep only the parent) are returned too.
    fn child_plan(
        graph: &CodeGraph,
        parents: &HashMap<NodeId, (String, usize)>,
        context: usize,
    ) -> (Vec<(NodeId, Vec<String>)>, Vec<String>) {
        let mut by_path: HashMap<&str, Vec<(NodeId, usize, usize)>> = HashMap::new();
        for id in parents.keys() {
            let Ok(node) = graph.get_node(*id) else { continue };
            let (Some(path), Some(start)) = (node.properties.get_string("path"), node_props::line_start_opt(node)) else { continue };
            let end = node_props::line_end_opt(node).unwrap_or(start);
            by_path.entry(path).or_default().push((*id, start as usize, end as usize));
        }
        let mut plan = Vec::new();
        let mut unreadable = Vec::new();
        let mut paths: Vec<_> = by_path.into_iter().collect();
        paths.sort_by(|a, b| a.0.cmp(b.0));
        for (path, symbols) in paths {
            let Ok(bytes) = std::fs::read(path) else {
                tracing::warn!("[QueryEngine] embedding children: source unreadable, parents only: {path}");
                unreadable.push(path.to_owned());
                continue;
            };
            let own = embed_children::own_text(&symbols, &crate::parser_registry::source_text(&bytes));
            let mut ids: Vec<_> = symbols.iter().map(|(id, _, _)| *id).collect();
            ids.sort();
            for id in ids {
                let (text, body) = &parents[&id];
                let own = own.get(&id).map(String::as_str).unwrap_or("");
                if embed_children::covered(own.len(), *body, text.len(), context) {
                    continue;
                }
                let Ok(node) = graph.get_node(id) else { continue };
                let header = embed_children::header(node_props::name(node), node.properties.get_string("signature").unwrap_or(""));
                let doc = node.properties.get_string("doc").unwrap_or("");
                plan.push((id, embed_children::children(&header, doc, own, context)));
            }
        }
        (plan, unreadable)
    }

    /// The embeddable symbols of a full pass with their parent text and the source body bytes
    /// that text includes, in graph order.
    fn embeddable_parents(graph: &CodeGraph, full_body: bool, split: bool) -> Vec<(NodeId, String, usize)> {
        let mut out = Vec::new();
        for (id, node) in graph.iter_nodes() {
            if !matches!(node.node_type, NodeType::Function | NodeType::Class | NodeType::Variable | NodeType::Interface | NodeType::Type) { continue; }
            let name = node_props::name(node);
            if name.is_empty() || name == "arrow_function" || name == "anonymous" { continue; }
            let (text, body) = Self::build_embed_text_parts(node, id, name, full_body, split, graph);
            out.push((id, text, body));
        }
        out
    }

    /// the parent texts and the child plan that a full embedding
    /// pass with full bodies builds for `graph` at `context` tokens, without an embedder, and the
    /// sources the plan could not read.
    pub fn embedding_plan(
        graph: &CodeGraph,
        split: bool,
        context: usize,
    ) -> (HashMap<NodeId, (String, usize)>, Vec<(NodeId, Vec<String>)>, Vec<String>) {
        let parents: HashMap<NodeId, (String, usize)> = Self::embeddable_parents(graph, true, split)
            .into_iter()
            .map(|(id, text, body)| (id, (text, body)))
            .collect();
        let (plan, unreadable) = Self::child_plan(graph, &parents, context);
        (parents, plan, unreadable)
    }

    /// Re-census exact inputs even when NodeIds stayed unchanged. Persistent
    /// proofs, not the presence of vec:<NodeId>, decide reuse.
    async fn delta_vectors_unlocked(
        &self,
        slug: Option<&str>,
        force: bool,
    ) -> Result<(), &'static str> {
        let Some(engine) = self.vector_engine.read().await.clone() else {
            return Ok(());
        };
        self.vectors_verified
            .store(false, std::sync::atomic::Ordering::Release);
        self.symbol_vectors.write().await.clear();
        self.child_vectors.write().await.clear();
        self.symbol_texts.write().await.clear();
        let full_body = self
            .full_body_embedding
            .load(std::sync::atomic::Ordering::Relaxed);
        let split = self
            .split_identifiers
            .load(std::sync::atomic::Ordering::Relaxed);
        let text_contract = Self::text_contract(full_body, split);
        let profile = engine.profile_digest().map(|model| {
            embedding_cache::digest(&[
                model.as_bytes(),
                text_contract.as_bytes(),
                &(engine.dimension() as u64).to_le_bytes(),
            ])
        });
        let graph = self.graph.read().await;
        let mut parents = HashMap::new();
        // one embedding per distinct text; its targets are parents and children
        let mut groups: Vec<(String, String, Vec<EmbedTarget>)> = Vec::new();
        let mut group_index = HashMap::new();
        let mut add = |text: String, target: EmbedTarget, groups: &mut Vec<(String, String, Vec<EmbedTarget>)>| {
            let input = embedding_cache::digest(&[text.as_bytes()]);
            let index = *group_index.entry(input.clone()).or_insert_with(|| {
                groups.push((input, text, Vec::new())); groups.len() - 1
            });
            groups[index].2.push(target);
        };
        for (id, text, body) in Self::embeddable_parents(&graph, full_body, split) {
            add(text.clone(), EmbedTarget::Parent(id), &mut groups);
            parents.insert(id, (text, body));
        }
        let mut child_counts: HashMap<NodeId, usize> = HashMap::new();
        if full_body {
            let context = engine.context_tokens().unwrap_or(embed_children::DEFAULT_CONTEXT);
            for (id, children) in Self::child_plan(&graph, &parents, context).0 {
                child_counts.insert(id, children.len());
                for (index, text) in children.into_iter().enumerate() {
                    add(text, EmbedTarget::Child(id, index), &mut groups);
                }
            }
        }
        drop(graph);
        let parent_count = parents.len();
        let symbol_texts = if isolated_builder() {
            drop(parents);
            HashMap::new()
        } else {
            parents.into_iter().map(|(id, (text, _))| (id, text)).collect()
        };
        let targets = parent_count + child_counts.values().sum::<usize>();
        crate::index_observation::total(targets);
        let keep: HashSet<_> = profile
            .as_deref()
            .map(|profile| {
                groups
                    .iter()
                    .map(|(input, _, _)| Entry::key(profile, input))
                    .collect()
            })
            .unwrap_or_default();
        let start = Instant::now();
        let mut vectors = VectorSet {
            parents: HashMap::with_capacity(parent_count),
            children: child_counts.iter().map(|(id, n)| (*id, vec![None; *n])).collect(),
        };
        if let Some(slug) = slug {
            let reuse = profile.as_deref().filter(|_| !force).map(|p| (p, engine.dimension()));
            // The input digest already identifies the deduplicated group. Never depend
            // on RocksDB iteration order for parent IDs, child slots or remote batches.
            embedding_cache::begin_plan(slug, &keep, reuse, |entry| {
                let Some(&index) = group_index.get(&entry.input) else { return };
                let (input, text, targets) = &mut groups[index];
                let Some((&last, others)) = targets.split_last() else { return };
                for &target in others { vectors.insert(target, entry.vector.clone()); }
                vectors.insert(last, entry.vector);
                crate::index_observation::advance(0, targets.len(), 0);
                drop(std::mem::take(targets));
                drop(std::mem::take(text));
                drop(std::mem::take(input));
            }).map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
        }
        drop(group_index);
        groups.retain(|(_, _, targets)| !targets.is_empty());
        if groups.is_empty() { groups.shrink_to_fit(); }
        let misses = groups;
        *self.completed_profile.write().await = profile.clone();
        *self.cache_plan.write().await = slug.map(|slug| (slug.to_owned(), keep));
        // Remove stale in-process mappings before a refresh can fail or stop.
        self.symbol_vectors.write().await.clear();
        self.child_vectors.write().await.clear();
        self.symbol_texts.write().await.clear();
        let mut pos = 0;
        let mut chunks = 0usize;
        let mut checkpoint = 0usize;
        // vectors written by the checkpoints, and the targets filled since the last one
        let (mut saved, mut fresh): (usize, Vec<EmbedTarget>) = (0, Vec::new());
        let mut chunk_size = if full_body { 16 } else { 64 };
        // up to `concurrency` consecutive chunks are embedded at once (1 for in-process models). Every request
        // carries its own range of `misses`; the results are applied in range order with the sequential logic, so a
        // vector can only reach the targets of the text it was computed from.
        let concurrency = engine.concurrency();
        // one check text per chunk embedded in parallel (position derived from the chunk, so different in every
        // chunk), re-embedded sequentially at the end: no parallel chunk is accepted without an independent match.
        let mut sampled: Vec<(usize, Vec<f32>)> = Vec::new();
        let mut parallelism = concurrency;
        while pos < misses.len() {
            if crate::index_operation::quiesce_pending() {
                if let Some(slug) = slug { Self::save_vectors_map(slug, &vectors.parents, &vectors.complete_children(), false).map_err(|_| "INDEX_PERSISTENCE_FAILED")?; }
                *self.symbol_vectors.write().await = vectors.parents;
                return Err("INDEX_INTERRUPTED_BY_PUBLICATION");
            }
            let mut ranges = Vec::new();
            let mut next = pos;
            if chunks.is_multiple_of(EMBED_MEM_CHECK_CHUNKS) {
                parallelism = embedding_parallelism(concurrency, available_memory_mb());
            }
            while ranges.len() < parallelism && next < misses.len() {
                let end = (next + chunk_size).min(misses.len());
                ranges.push((next, end));
                next = end;
            }
            let embed = |(from, to): (usize, usize)| {
                let texts: Vec<&str> = misses[from..to].iter().map(|(_, text, _)| text.as_str()).collect();
                // Misses always go to the backend, including rebuild force. Volatile
                // hits cannot conceal a cache proof failure or a requested full pass.
                engine.embed_batch_uncached(&texts)
            };
            let results: Vec<_> = if ranges.len() == 1 {
                vec![embed(ranges[0])]
            } else {
                std::thread::scope(|scope| {
                    let handles: Vec<_> = ranges.iter().map(|&range| scope.spawn(move || embed(range))).collect();
                    handles
                        .into_iter()
                        .map(|handle| handle.join().unwrap_or_else(|_| Err(codegraph_memory::MemoryError::embedding("EMBEDDING_THREAD_PANIC"))))
                        .collect()
                })
            };
            // with concurrency > 1 every chunk is checked, also one sent alone (the last of
            // an odd round): its position depends on the symbol order, and the service batches it with other requests
            let parallel = concurrency > 1;
            for ((from, end), result) in ranges.into_iter().zip(results) {
                let count: usize = misses[from..end].iter().map(|(_, _, targets)| targets.len()).sum();
                let batch = match result {
                    Ok(batch)
                        if batch.len() == end - from
                            && batch
                                .iter()
                                .all(|v| embedding_cache::valid(v, engine.dimension())) =>
                    {
                        batch
                    }
                    // the reason of every INDEX_EMBEDDING_FAILED is logged
                    Ok(batch) => {
                        tracing::error!(
                            "[QueryEngine] INDEX_EMBEDDING_FAILED: batch {}..{} returned {} vectors, {} invalid (dimension {})",
                            from, end, batch.len(),
                            batch.iter().filter(|v| !embedding_cache::valid(v, engine.dimension())).count(),
                            engine.dimension()
                        );
                        crate::index_observation::advance(0, 0, count);
                        return Err("INDEX_EMBEDDING_FAILED");
                    }
                    Err(error) => {
                        tracing::error!("[QueryEngine] INDEX_EMBEDDING_FAILED: batch {}..{}: {}", from, end, error);
                        crate::index_observation::advance(0, 0, count);
                        return Err("INDEX_EMBEDDING_FAILED");
                    }
                };
                let mut entries = Vec::new();
                let check = from + (from.wrapping_mul(2_654_435_761) >> 7) % (end - from);
                for (offset, ((input, _, targets), vector)) in misses[from..end].iter().zip(batch).enumerate() {
                    if parallel && from + offset == check {
                        sampled.push((check, vector.clone()));
                    }
                    if let Some(profile) = profile.as_deref() {
                        entries.push((
                            Entry::key(profile, input),
                            Entry::new(profile, input, vector.clone()),
                        ));
                    }
                    for target in targets {
                        vectors.insert(*target, vector.clone());
                    }
                    fresh.extend(targets.iter().copied());
                }
                if let Some(slug) = slug {
                    // v0->v1 migration and entry proof are a single durable batch.
                    embedding_cache::persist(slug, &entries).map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
                }
                crate::index_observation::advance(count, 0, 0);
                checkpoint += count; pos = end; chunks += 1;
                let pressured = chunks.is_multiple_of(EMBED_MEM_CHECK_CHUNKS) && embed_memory_pressured(available_memory_mb());
                if pressured { chunk_size = (chunk_size / 2).max(4); }
                if checkpoint >= EMBED_CHECKPOINT_SYMBOLS || (pressured && checkpoint > 0) {
                    if let Some(slug) = slug {
                        // the first checkpoint writes what there is, the next ones what is new
                        let new = (saved > 0).then(|| vectors.only(&fresh));
                        let (parents, children) = match &new {
                            Some((parents, children)) => (parents, children),
                            None => (&vectors.parents, &vectors.complete_children()),
                        };
                        Self::save_vectors_map_with_cache(slug, parents, children, false, None, None, saved).map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
                        saved += parents.len() + children.values().map(Vec::len).sum::<usize>();
                    }
                    fresh.clear();
                    checkpoint = 0;
                }
                if chunks.is_multiple_of(10) { tracing::info!("[QueryEngine] Embedded {} current symbols", vectors.parents.len()); }
            }
        }
        if concurrency > 1 && !sampled.is_empty() {
            // sequential requests for the check texts; every vector must be the one of its own text.
            let texts: Vec<&str> = sampled.iter().map(|(index, _)| misses[*index].1.as_str()).collect();
            let mut again = Vec::with_capacity(texts.len());
            tracing::info!("[QueryEngine] assignment check: {} sampled texts", texts.len());
            for part in texts.chunks(64) {
                again.extend(engine.embed_batch_uncached(part).map_err(|error| {
                    tracing::error!("[QueryEngine] INDEX_EMBEDDING_FAILED: assignment check request: {}", error);
                    "INDEX_EMBEDDING_FAILED"
                })?);
            }
            let cosine = |a: &[f32], b: &[f32]| {
                let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
                let norm = (a.iter().map(|x| x * x).sum::<f32>() * b.iter().map(|y| y * y).sum::<f32>()).sqrt();
                if norm > 0.0 { dot / norm } else { 0.0 }
            };
            if again.len() != sampled.len()
                || sampled.iter().zip(&again).any(|((_, stored), fresh)| cosine(stored, fresh) < 0.999)
            {
                tracing::error!("[QueryEngine] embedding assignment check failed");
                // never let a possibly misassigned vector survive in the durable cache for the next run
                if let Some(slug) = slug { let _ = embedding_cache::invalidate(slug); }
                return Err("INDEX_EMBEDDING_FAILED");
            }
        }
        // Even a reuse-only/empty plan migrates the marker, without an ACK.
        if let Some(slug) = slug { embedding_cache::persist(slug, &[]).map_err(|_| "INDEX_PERSISTENCE_FAILED")?; }
        // The final publication consumes the child vectors; only checkpoints
        // need to keep the unfinished blocks alive for the next iteration.
        let children: HashMap<_, _> = vectors.children.into_iter().filter_map(|(id, blocks)| {
            blocks.into_iter().collect::<Option<Vec<_>>>().map(|v| (id, v))
        }).collect();
        if children.len() != child_counts.len() {
            tracing::error!(
                "[QueryEngine] INDEX_EMBEDDING_FAILED: {} symbols with complete child vectors, {} expected",
                children.len(), child_counts.len()
            );
            return Err("INDEX_EMBEDDING_FAILED");
        }
        let child_count: usize = children.values().map(Vec::len).sum();
        *self.symbol_vectors.write().await = vectors.parents;
        *self.child_vectors.write().await = children;
        *self.symbol_texts.write().await = symbol_texts;
        self.vectors_verified.store(true, std::sync::atomic::Ordering::Release);
        tracing::info!("[QueryEngine] Built {} symbol vectors and {} child vectors ({} unique misses) in {:?}",
            self.symbol_vectors.read().await.len(), child_count, misses.len(), start.elapsed());
        Ok(())
    }

    /// Embed only symbols that don't have vectors yet (after loading persisted vectors).
    /// Much faster than full rebuild when only a few files changed.
    pub async fn embed_missing_symbols(&self) {
        self.embed_missing_symbols_checkpointed(None).await;
    }

    /// [`Self::embed_missing_symbols`] with chunking, RAM backpressure and
    /// (with a `slug`) periodic vector checkpoints — see
    /// [`Self::build_symbol_vectors_checkpointed`]. This is also the resume
    /// path after a crash-interrupted embed run: persisted checkpoint vectors
    /// load on startup and this fills in only the remainder.
    pub async fn embed_missing_symbols_checkpointed(&self, slug: Option<&str>) {
        let _embedding_guard = self.embedding_lock.lock().await;
        self.embed_missing_symbols_unlocked(slug).await;
    }

    async fn embed_missing_symbols_unlocked(&self, slug: Option<&str>) {
        self.build_symbol_vectors_unlocked(slug).await;
    }

    pub(crate) async fn refresh_symbol_vectors_checkpointed(
        &self,
        slug: &str,
    ) -> std::result::Result<(), String> {
        self.refresh_symbol_vectors_with_loader(slug, self.load_symbol_vectors(slug))
            .await
    }

    async fn refresh_symbol_vectors_with_loader(
        &self,
        slug: &str,
        load_vectors: impl std::future::Future<Output = usize> + Send,
    ) -> std::result::Result<(), String> {
        let _embedding_guard = self.embedding_lock.lock().await;
        load_vectors.await;
        self.delta_vectors_unlocked(Some(slug), false).await.map_err(str::to_owned)?;
        self.prune_orphan_vectors().await;
        self.save_symbol_vectors(slug).await
    }

    pub(crate) async fn operation_embeddings(
        &self,
        expected_model: &str,
        slug: &str,
        force: bool,
    ) -> Result<usize, &'static str> {
        crate::index_operation::check_interruption()?;
        let _embedding_guard = self.embedding_lock.lock().await;
        let engine = self.vector_engine.read().await.clone().ok_or_else(|| {
            tracing::error!("[QueryEngine] INDEX_EMBEDDING_FAILED: no embedding engine");
            "INDEX_EMBEDDING_FAILED"
        })?;
        let model = served_model(engine.model_name()).ok_or_else(|| {
            tracing::error!("[QueryEngine] INDEX_EMBEDDING_FAILED: model {} is not served", engine.model_name());
            "INDEX_EMBEDDING_FAILED"
        })?;
        if model != expected_model {
            tracing::error!("[QueryEngine] INDEX_EMBEDDING_FAILED: model {} instead of {}", model, expected_model);
            return Err("INDEX_EMBEDDING_FAILED");
        }
        self.symbol_vectors.write().await.clear();
        self.child_vectors.write().await.clear();
        self.symbol_texts.write().await.clear();
        self.delta_vectors_unlocked(Some(slug), force).await?;
        crate::index_operation::check_interruption()?;
        let graph = self.graph.read().await;
        let vectors = self.symbol_vectors.read().await;
        for (node_id, node) in graph.iter_nodes() {
            if !matches!(node.node_type, NodeType::Function | NodeType::Class | NodeType::Variable | NodeType::Interface | NodeType::Type) {
                continue;
            }
            let name = node_props::name(node);
            if name.is_empty() || name == "arrow_function" || name == "anonymous" {
                continue;
            }
            let Some(vector) = vectors.get(&node_id) else {
                tracing::error!(
                    "[QueryEngine] INDEX_EMBEDDING_FAILED: no vector for {:?} `{}` ({} vectors for the graph)",
                    node.node_type, name, vectors.len()
                );
                return Err("INDEX_EMBEDDING_FAILED");
            };
            if vector.len() != engine.dimension() || !vector.iter().all(|value| value.is_finite())
                || !vector.iter().any(|value| *value != 0.0) {
                tracing::error!(
                    "[QueryEngine] INDEX_EMBEDDING_FAILED: invalid vector for {:?} `{}` (dimension {} of {}, finite {}, non-zero {})",
                    node.node_type, name, vector.len(), engine.dimension(),
                    vector.iter().all(|value| value.is_finite()), vector.iter().any(|value| *value != 0.0)
                );
                return Err("INDEX_EMBEDDING_FAILED");
            }
        }
        self.verify_vectors(&vectors, engine.dimension()).await?;
        Ok(vectors.len())
    }

    /// every child vector belongs to a symbol with a parent vector and is valid
    /// (dimension, finite, not null).
    async fn verify_vectors(&self, parents: &HashMap<NodeId, Vec<f32>>, dimension: usize) -> Result<(), &'static str> {
        let children = self.child_vectors.read().await;
        for (node_id, blocks) in children.iter() {
            if !parents.contains_key(node_id) || blocks.is_empty() {
                tracing::error!(
                    "[QueryEngine] INDEX_EMBEDDING_FAILED: child vectors of {:?} without a parent vector or empty ({} blocks)",
                    node_id, blocks.len()
                );
                return Err("INDEX_EMBEDDING_FAILED");
            }
            if blocks.iter().any(|vector| vector.len() != dimension
                || !vector.iter().all(|value| value.is_finite()) || !vector.iter().any(|value| *value != 0.0)) {
                tracing::error!("[QueryEngine] INDEX_EMBEDDING_FAILED: invalid child vector of {:?}", node_id);
                return Err("INDEX_EMBEDDING_FAILED");
            }
        }
        Ok(())
    }

    pub(crate) async fn invalidate_embedding_cache(
        &self,
        slug: &str,
    ) -> std::result::Result<(), String> {
        let _guard = self.embedding_lock.lock().await;
        embedding_cache::invalidate(slug)?;
        if let Some(engine) = self.vector_engine.read().await.as_ref() { engine.clear_cache(); }
        Ok(())
    }

    pub async fn save_symbol_vectors(&self, slug: &str) -> std::result::Result<(), String> {
        if self.vector_engine.read().await.is_some() && !self.vectors_verified.load(std::sync::atomic::Ordering::Acquire) {
            return Err("Embedding plan incomplete or failed".into());
        }
        let vecs = self.symbol_vectors.read().await;
        let children = self.child_vectors.read().await;
        let plan = self.cache_plan.read().await;
        Self::save_vectors_map_with_cache(
            slug,
            &vecs,
            &children,
            true,
            plan.as_ref()
                .filter(|(namespace, _)| namespace == slug)
                .map(|(_, keys)| keys),
            self.completed_profile.read().await.as_deref(),
            0,
        )
    }

    /// Write a vector map to RocksDB under `slug`. `complete = false` marks a
    /// mid-run checkpoint (`embedding_status = partial:N`) so status readers
    /// never mistake a crash-interrupted run for a finished one.
    fn save_vectors_map(
        slug: &str,
        vecs: &HashMap<NodeId, Vec<f32>>,
        children: &HashMap<NodeId, Vec<Vec<f32>>>,
        complete: bool,
    ) -> std::result::Result<(), String> {
        Self::save_vectors_map_with_cache(slug, vecs, children, complete, None, None, 0)
    }

    fn save_vectors_map_with_cache(
        slug: &str,
        vecs: &HashMap<NodeId, Vec<f32>>,
        children: &HashMap<NodeId, Vec<Vec<f32>>>,
        complete: bool,
        cache_keys: Option<&HashSet<Vec<u8>>>,
        profile: Option<&str>,
        already_saved: usize,
    ) -> std::result::Result<(), String> {
        use codegraph::storage::BatchOperation;
        use codegraph::{NamespacedBackend, RocksDBBackend, StorageBackend};

        if vecs.is_empty() && children.is_empty() && !complete {
            return Ok(());
        }

        let db_path = crate::memory::shared_graph_db_path().map_err(|e| format!("{e}"))?;
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create ~/.codegraph: {e}"))?;
        }

        let rocks =
            crate::shared_store::writer(&db_path).map_err(|e| format!("Failed to open graph.db: {e}"))?;
        let mut namespaced = NamespacedBackend::new(Box::new(rocks), slug);

        let mut operations = Vec::new();
        if let Some(keys) = cache_keys { operations.extend(embedding_cache::prune_batch(&namespaced, keys)?); }
        if complete {
            operations.push(match profile {
                Some(profile) => BatchOperation::Put {
                    key: embedding_cache::PROFILE_KEY.to_vec(),
                    value: profile.as_bytes().to_vec(),
                },
                None => BatchOperation::Delete {
                    key: embedding_cache::PROFILE_KEY.to_vec(),
                },
            });
            namespaced.visit_prefix(b"vec:", &mut |key, _| {
                if !std::str::from_utf8(&key[4..]).ok().and_then(|id| id.parse::<NodeId>().ok())
                    .is_some_and(|id| vecs.contains_key(&id)) {
                    operations.push(BatchOperation::Delete { key: key.to_vec() });
                }
            }).map_err(|e| format!("Failed to scan persisted vectors: {e}"))?;
            // child vectors `cvec:<NodeId>:<block>`
            namespaced.visit_prefix(b"cvec:", &mut |key, _| {
                if !std::str::from_utf8(&key[5..]).ok().and_then(|v| v.split_once(':'))
                    .and_then(|(id, i)| children.get(&id.parse::<NodeId>().ok()?)?.get(i.parse::<usize>().ok()?))
                    .is_some() {
                    operations.push(BatchOperation::Delete { key: key.to_vec() });
                }
            }).map_err(|e| format!("Failed to scan persisted child vectors: {e}"))?;
        }

        // Serialize directly into the atomic native batch.
        let parents = vecs.iter().map(|(id, vector)| BatchOperation::Put {
            key: format!("vec:{id}").into_bytes(),
            value: vector.iter().flat_map(|f| f.to_le_bytes()).collect(),
        });
        let blocks = children.iter().flat_map(|(id, blocks)| {
            blocks.iter().enumerate().map(move |(i, vector)| BatchOperation::Put {
                key: format!("cvec:{id}:{i}").into_bytes(),
                value: vector.iter().flat_map(|f| f.to_le_bytes()).collect(),
            })
        });

        // Write embedding status: parent and child vectors
        let total = already_saved + vecs.len() + children.values().map(Vec::len).sum::<usize>();
        let status = if complete {
            format!("complete:{total}")
        } else {
            format!("partial:{total}")
        };
        operations.push(BatchOperation::Put {
            key: b"embedding_status".to_vec(),
            value: status.into_bytes(),
        });
        if isolated_builder() {
            let limit = match available_memory_mb() {
                1..=1536 => 256,
                1537..=4096 => 1024,
                _ => 4096,
            };
            persist_blocks(&mut namespaced, parents.chain(blocks), operations, limit,
                || crate::index_operation::check_interruption().map_err(str::to_owned))?;
        } else {
            namespaced.write_stream(&mut operations.into_iter().chain(parents).chain(blocks))
                .map_err(|e| format!("Failed to persist vector batch: {e}"))?;
        }
        namespaced
            .flush()
            .map_err(|e| format!("Failed to flush vector batch: {e}"))?;
        if complete {
            if let Some(keys) = cache_keys { embedding_cache::complete_shared_plan(slug, keys)?; }
        }

        tracing::info!(
            "[QueryEngine] Saved {} symbol vectors to graph.db (namespace: {}, {})",
            vecs.len(),
            slug,
            if complete { "complete" } else { "checkpoint" }
        );
        Ok(())
    }

    /// Check if embeddings are complete (persisted status in RocksDB).
    /// Returns (is_complete, count) or (false, 0) if no status found.
    pub fn check_embedding_status(slug: &str) -> (bool, usize) {
        use codegraph::{NamespacedBackend, RocksDBBackend, StorageBackend};

        let db_path = match crate::memory::shared_graph_db_path() {
            Ok(p) if p.exists() => p,
            _ => return (false, 0),
        };

        let rocks = match if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") { RocksDBBackend::open_read_only(&db_path).map_err(|e| e.to_string()) } else { crate::shared_store::writer(&db_path) } {
            Ok(r) => r,
            Err(_) => return (false, 0),
        };
        let namespaced = NamespacedBackend::new(Box::new(rocks), slug);

        match namespaced.get(b"embedding_status") {
            Ok(Some(value)) => {
                let status = String::from_utf8_lossy(&value);
                if let Some(count_str) = status.strip_prefix("complete:") {
                    let count = count_str.parse::<usize>().unwrap_or(0);
                    (true, count)
                } else {
                    (false, 0)
                }
            }
            _ => (false, 0),
        }
    }

    /// Check if embeddings are ready (either loaded from persistence or built in background).
    pub fn are_embeddings_ready(&self) -> bool {
        !self
            .symbol_vectors
            .try_read()
            .map(|v| v.is_empty())
            .unwrap_or(true)
    }

    pub fn semantic_snapshot_ready(&self) -> bool {
        self.vectors_verified.load(std::sync::atomic::Ordering::Acquire)
    }

    pub async fn snapshot_embedding_profile(&self) -> Option<String> {
        self.completed_profile.read().await.clone()
    }

    /// Load persisted symbol vectors from RocksDB.
    ///
    /// Scans for keys prefixed with `vec:` in the project namespace.
    /// Returns the number of vectors loaded, or 0 if none found.
    pub async fn load_symbol_vectors(&self, slug: &str) -> usize {
        use codegraph::{NamespacedBackend, RocksDBBackend, StorageBackend};

        let db_path = match crate::memory::shared_graph_db_path() {
            Ok(p) => p,
            Err(_) => return 0,
        };

        if !db_path.exists() {
            return 0;
        }

        let rocks = match if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") { RocksDBBackend::open_read_only(&db_path).map_err(|e| e.to_string()) } else { crate::shared_store::writer(&db_path) } {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("[QueryEngine] Failed to open graph.db for vectors: {}", e);
                return 0;
            }
        };
        let namespaced = NamespacedBackend::new(Box::new(rocks), slug);
        if let Ok(mut mismatch) = self.profile_mismatch.lock() { *mismatch = None; }

        if let Some(engine) = self.vector_engine.read().await.as_ref() {
            let full_body = self
                .full_body_embedding
                .load(std::sync::atomic::Ordering::Relaxed);
            let split = self
                .split_identifiers
                .load(std::sync::atomic::Ordering::Relaxed);
            let contract = Self::text_contract(full_body, split);
            let expected = engine.profile_digest().map(|model| {
                embedding_cache::digest(&[
                    model.as_bytes(),
                    contract.as_bytes(),
                    &(engine.dimension() as u64).to_le_bytes(),
                ])
            });
            let persisted = namespaced.get(embedding_cache::PROFILE_KEY).ok().flatten();
            if expected.is_none()
                || persisted != expected.as_ref().map(|profile| profile.as_bytes().to_vec())
            {
                if let Ok(mut mismatch) = self.profile_mismatch.lock() {
                    *mismatch = Some((expected.clone(), persisted.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())));
                }
                self.symbol_vectors.write().await.clear();
                self.child_vectors.write().await.clear();
                return 0;
            }
            if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") {
                *self.completed_profile.write().await = expected;
            }
        }

        let reader = std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true");
        let dimension = self.vector_engine.read().await.as_ref().map(|engine| engine.dimension());
        let mut symbol_vecs = HashMap::new();
        if let Err(e) = namespaced.visit_prefix(b"vec:", &mut |key, value| {
            let Some(id) = std::str::from_utf8(key).ok().and_then(|k| k.strip_prefix("vec:"))
                .and_then(|id| id.parse::<NodeId>().ok()) else { return };
            if value.len() % 4 != 0 { return; }
            let vec: Vec<f32> = value.chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
            if reader && (dimension != Some(vec.len()) || !vec.iter().all(|v| v.is_finite())
                || !vec.iter().any(|v| *v != 0.0)) { return; }
            symbol_vecs.insert(id, vec);
        }) {
            tracing::warn!("[QueryEngine] Failed to scan vectors: {}", e);
            return 0;
        }
        let mut loaded = symbol_vecs.len();
        let mut blocks: HashMap<NodeId, std::collections::BTreeMap<usize, Vec<f32>>> = HashMap::new();
        if let Err(e) = namespaced.visit_prefix(b"cvec:", &mut |key, value| {
            let Some((node_id, index)) = std::str::from_utf8(key)
                .ok()
                .and_then(|key| key.strip_prefix("cvec:"))
                .and_then(|rest| rest.split_once(':'))
                .and_then(|(id, i)| Some((id.parse::<NodeId>().ok()?, i.parse::<usize>().ok()?)))
            else {
                return;
            };
            if value.len() % 4 != 0 {
                return;
            }
            let vec: Vec<f32> = value
                .chunks_exact(4)
                .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
                .collect();
            if reader
                && (dimension != Some(vec.len()) || !vec.iter().all(|value| value.is_finite()) || !vec.iter().any(|value| *value != 0.0))
            {
                return;
            }
            blocks.entry(node_id).or_default().insert(index, vec);
        }) {
            tracing::warn!("[QueryEngine] Failed to scan child vectors: {}", e);
            return 0;
        }
        *self.symbol_vectors.write().await = symbol_vecs;
        let mut child_vecs = self.child_vectors.write().await;
        child_vecs.clear();
        for (node_id, blocks) in blocks {
            if blocks.keys().copied().eq(0..blocks.len()) {
                loaded += blocks.len();
                child_vecs.insert(node_id, blocks.into_values().collect());
            }
        }
        drop(child_vecs);

        tracing::info!(
            "[QueryEngine] Loaded {} symbol and child vectors from graph.db (namespace: {})",
            loaded,
            slug
        );
        if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") {
            let (complete, count) = Self::check_embedding_status(slug);
            self.vectors_verified.store(
                complete && count == loaded,
                std::sync::atomic::Ordering::Release,
            );
        }
        loaded
    }

    /// Remove vectors for symbols from a deleted file.
    pub async fn remove_file_vectors(&self, file_path: &str) {
        let graph = self.graph.read().await;
        let mut symbol_vecs = self.symbol_vectors.write().await;
        let mut symbol_texts = self.symbol_texts.write().await;

        // Find node IDs that belonged to this file path and remove their vectors
        let mut removed = 0;
        let stale_ids: Vec<NodeId> = symbol_vecs
            .keys()
            .copied()
            .filter(|&node_id| {
                graph
                    .get_node(node_id)
                    .map(|n| {
                        n.properties
                            .get_string("path")
                            .map(|p| p == file_path)
                            .unwrap_or(false)
                    })
                    // Node was deleted from graph — its vector is stale
                    .unwrap_or(true)
            })
            .collect();

        // Only remove vectors for nodes that are actually gone from the graph
        let mut child_vecs = self.child_vectors.write().await;
        for node_id in &stale_ids {
            if graph.get_node(*node_id).is_err() {
                symbol_vecs.remove(node_id);
                child_vecs.remove(node_id);
                symbol_texts.remove(node_id);
                removed += 1;
            }
        }

        if removed > 0 {
            tracing::info!(
                "[QueryEngine] Removed {} stale vectors for {}",
                removed,
                file_path
            );
        }
    }

    /// Re-embed only symbols from a specific file path.
    /// Called on did_save to incrementally update embeddings without rebuilding all.
    pub async fn update_file_vectors(&self, file_path: &str) {
        let engine = match self.vector_engine.read().await.clone() {
            Some(e) => e,
            None => {
                tracing::debug!(
                    "[QueryEngine] No vector engine, skipping file embedding for {}",
                    file_path
                );
                return;
            }
        };

        let graph = self.graph.read().await;

        // Collect symbols from this file only
        let full_body = self.full_body_embedding.load(std::sync::atomic::Ordering::Relaxed);
        let mut node_ids = Vec::new();
        let mut texts = Vec::new();
        let mut parents = HashMap::new();

        for (node_id, node) in graph.iter_nodes() {
            if !matches!(
                node.node_type,
                NodeType::Function
                    | NodeType::Class
                    | NodeType::Variable
                    | NodeType::Interface
                    | NodeType::Type
            ) {
                continue;
            }

            let path = node_props::path(node);
            if !path.ends_with(file_path) && !file_path.ends_with(path) {
                continue;
            }

            let name = node_props::name(node);
            if name.is_empty() || name == "arrow_function" || name == "anonymous" {
                continue;
            }

            let (embed_text, body) = Self::build_embed_text_parts(
                node,
                node_id,
                name,
                full_body,
                self.split_identifiers
                    .load(std::sync::atomic::Ordering::Relaxed),
                &graph,
            );

            node_ids.push(node_id);
            parents.insert(node_id, (embed_text.clone(), body));
            texts.push(embed_text);
        }

        // the children of the file's symbols, with the same rules as a full pass
        let plan = if full_body {
            Self::child_plan(&graph, &parents, engine.context_tokens().unwrap_or(embed_children::DEFAULT_CONTEXT)).0
        } else {
            Vec::new()
        };
        drop(graph);

        if texts.is_empty() {
            return;
        }

        let child_texts: Vec<&str> = plan.iter().flat_map(|(_, texts)| texts.iter().map(String::as_str)).collect();
        let text_refs: Vec<&str> = texts.iter().map(|s| s.as_str()).chain(child_texts).collect();
        match engine.embed_batch(&text_refs) {
            Ok(mut vectors) => {
                let child_vectors = vectors.split_off(texts.len());
                let mut symbol_vecs = self.symbol_vectors.write().await;
                let mut symbol_texts = self.symbol_texts.write().await;
                let mut child_vecs = self.child_vectors.write().await;
                for id in &node_ids {
                    child_vecs.remove(id);
                }
                let mut child_vectors = child_vectors.into_iter();
                for (id, texts) in &plan {
                    child_vecs.insert(*id, child_vectors.by_ref().take(texts.len()).collect());
                }
                for (i, vec) in vectors.into_iter().enumerate() {
                    symbol_vecs.insert(node_ids[i], vec);
                    symbol_texts.insert(node_ids[i], texts[i].clone());
                }
                tracing::info!(
                    "[QueryEngine] Re-embedded {} symbols from {}",
                    node_ids.len(),
                    file_path
                );
            }
            Err(e) => {
                tracing::warn!(
                    "[QueryEngine] Failed to re-embed file {}: {:?}",
                    file_path,
                    e
                );
            }
        }
    }

    /// Drop vectors whose node no longer exists in the graph.
    ///
    /// Re-parsing a file deletes its old nodes and creates new ones with fresh
    /// IDs, leaving the old IDs' vectors orphaned. Left unchecked these accumulate
    /// across every edit. Semantic search already skips dead nodes, so this is
    /// hygiene (bounded memory) rather than a correctness fix.
    pub async fn prune_orphan_vectors(&self) {
        let live: std::collections::HashSet<NodeId> = {
            let graph = self.graph.read().await;
            graph.iter_nodes().map(|(id, _)| id).collect()
        };

        let mut vecs = self.symbol_vectors.write().await;
        let before = vecs.len();
        vecs.retain(|id, _| live.contains(id));
        let removed = before - vecs.len();
        drop(vecs);
        self.child_vectors.write().await.retain(|id, _| live.contains(id));

        if removed > 0 {
            self.symbol_texts
                .write()
                .await
                .retain(|id, _| live.contains(id));
            tracing::debug!("[QueryEngine] pruned {} orphan vectors", removed);
        }
    }

    /// Search for symbols by name, docstring, or comments.
    /// Uses hybrid BM25 + semantic scoring when vector engine is available.
    pub async fn symbol_search(&self, query: &str, options: &SearchOptions) -> SymbolSearchResult {
        let start = Instant::now();

        // the query embedding and vector scoring run before the graph and text locks
        // are taken, so model inference never holds them (same inputs, same scores).
        let mut semantic_scores = self.compute_semantic_scores(query).await;
        // a descriptive question is ordered by meaning inside the non-exact group
        let descriptive = evidence::is_descriptive(query);
        let tests_last = descriptive && !evidence::mentions_tests(query);

        let text_index = self.text_index.read().await;
        let coverage_index = Arc::clone(&*self.coverage_index.read().await);
        let lexical_index = Arc::clone(&*self.lexical_files.read().await);
        let graph = self.graph.read().await;

        // Fetch more candidates when type-filtering to avoid missing targets ranked lower in BM25
        let fetch_multiplier = if options.symbol_types.is_empty() {
            2
        } else {
            10
        };
        // with filters the candidate pool is the filtered top-k, never a cut first
        let admits = |id: NodeId| {
            graph.get_node(id).is_ok_and(|node| {
                options.filters.admits(
                    &crate::domain::scope::relative_path(node_props::path(node)),
                    node.properties.get_string("language"),
                )
            })
        };
        let text_results = if options.filters.active() {
            text_index.search_scoped_top_k(
                query,
                options.limit * fetch_multiplier,
                admits,
                |id| format!("{id:020}"),
                Instant::now() + std::time::Duration::from_secs(5),
            )
        } else {
            text_index.search(query, options.limit * fetch_multiplier)
        };

        if options.filters.active() {
            semantic_scores.retain(|id, _| admits(*id));
        }
        let has_semantic = !semantic_scores.is_empty();

        // Find max BM25 score for normalization
        let max_bm25 = text_results
            .iter()
            .map(|r| r.score)
            .fold(0.0f32, f32::max)
            .max(0.001); // avoid division by zero

        // Merge BM25 candidates with semantic-only candidates
        let mut all_candidate_ids: HashSet<NodeId> =
            text_results.iter().map(|r| r.node_id).collect();
        if has_semantic {
            // Add top semantic candidates that BM25 missed (the key value of semantic search).
            // partial top-k selection instead of sorting every scored symbol; ties at the
            // boundary are broken by NodeId (before: unspecified HashMap order).
            // a wider semantic pool for a descriptive question
            let semantic_pool = if descriptive {
                (options.limit * 5).max(50)
            } else {
                options.limit * fetch_multiplier
            };
            for node_id in top_k_scores(&semantic_scores, semantic_pool) {
                all_candidate_ids.insert(node_id);
            }
        }

        // exact simple/qualified names join the pool independently of the fuzzy cut
        for id in Self::exact_symbol_candidates(&text_index, &graph, query) {
            if admits(id) {
                all_candidate_ids.insert(id);
            }
        }

        // Build BM25 score lookup
        let bm25_scores: HashMap<NodeId, f32> =
            text_results.iter().map(|r| (r.node_id, r.score)).collect();
        let bm25_reasons: HashMap<NodeId, &str> = text_results
            .iter()
            .map(|r| {
                (
                    r.node_id,
                    match r.match_reason {
                        super::text_index::MatchReason::SymbolName => "SymbolName",
                        super::text_index::MatchReason::Docstring => "Docstring",
                        super::text_index::MatchReason::Comment => "Comment",
                        super::text_index::MatchReason::Multiple => "Multiple",
                    },
                )
            })
            .collect();

        // cosine range of the candidate pool (a candidate without a score counts as 0)
        let (cosine_low, cosine_high) = all_candidate_ids.iter().fold((f32::MAX, f32::MIN), |(low, high), id| {
            let cosine = semantic_scores.get(id).copied().unwrap_or(0.0);
            (low.min(cosine), high.max(cosine))
        });
        // documentation and source coverage of a descriptive question; the symbols covering it best
        // join the pool (after the cosine range, so they do not stretch it)
        let coverage = if descriptive && has_semantic { coverage_index.coverage(query) } else { HashMap::new() };
        if !coverage.is_empty() {
            let mut covering: Vec<(NodeId, f32)> = coverage
                .iter()
                .map(|(id, (doc, body))| (*id, super::coverage::admission(*doc, *body)))
                .filter(|(id, admission)| *admission >= super::coverage::ADMISSION_MIN && admits(*id))
                .collect();
            covering.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            all_candidate_ids.extend(covering.into_iter().take(50).map(|(id, _)| id));
        }
        // the best whole-file lexical matches; up to 5 of the best symbols of each join the pool
        // (documentation/source coverage, then cosine, then line), so the file can be shown
        let lexical_paths: Vec<String> = if descriptive && has_semantic && !lexical_index.is_empty() {
            let ranked = lexical_index.rank(query, !tests_last, admits, super::lexical_files::FUSE_FILES);
            for (file, _) in &ranked {
                let mut symbols: Vec<(usize, NodeId)> =
                    lexical_index.symbols(*file).iter().copied().filter(|id| admits(*id)).enumerate().collect();
                let key = |&(line, id): &(usize, NodeId)| {
                    let (doc, body) = coverage.get(&id).copied().unwrap_or_default();
                    (super::coverage::admission(doc, body), semantic_scores.get(&id).copied().unwrap_or(0.0), line)
                };
                symbols.sort_by(|a, b| {
                    let (ka, kb) = (key(a), key(b));
                    kb.0.total_cmp(&ka.0).then_with(|| kb.1.total_cmp(&ka.1)).then_with(|| ka.2.cmp(&kb.2))
                });
                all_candidate_ids.extend(symbols.into_iter().take(5).map(|(_, id)| id));
            }
            ranked.into_iter().map(|(file, _)| lexical_index.path(file).to_owned()).collect()
        } else {
            Vec::new()
        };
        // for a question in words (descriptive or with several identifiers), the files
        // `git grep -i -w -F` would rank first, test files included, with or without embeddings
        let (lexical_words, grep_files) = if evidence::is_worded_question(query) && !lexical_index.is_empty() {
            lexical_index.grep_files(query, admits, GREP_FILES)
        } else {
            (Vec::new(), Vec::new())
        };
        let total_matches = all_candidate_ids.len();

        // Score and filter all candidates
        let mut scored_results = Vec::new();
        for &node_id in &all_candidate_ids {
            if let Ok(node) = graph.get_node(node_id) {
                // Apply symbol type filter
                if !options.symbol_types.is_empty() {
                    let node_type_matches = options.symbol_types.iter().any(|st| {
                        matches!(
                            (st, &node.node_type),
                            (SymbolType::Function, NodeType::Function)
                                | (SymbolType::Class, NodeType::Class)
                                | (SymbolType::Variable, NodeType::Variable)
                                | (SymbolType::Module, NodeType::Module)
                                | (SymbolType::Interface, NodeType::Interface)
                                | (SymbolType::Type, NodeType::Type)
                        )
                    });
                    if !node_type_matches {
                        continue;
                    }
                }

                let symbol_info = self.node_to_symbol_info_opts(&graph, node_id, options.compact);
                if let Some(symbol) = symbol_info {
                    if !options.include_private && !symbol.is_public {
                        continue;
                    }

                    // Compute hybrid score
                    let bm25_norm = bm25_scores.get(&node_id).copied().unwrap_or(0.0) / max_bm25;
                    let semantic_sim = semantic_scores.get(&node_id).copied().unwrap_or(0.0);

                    let score = if has_semantic && descriptive {
                        let (doc, body) = coverage.get(&node_id).copied().unwrap_or_default();
                        evidence::descriptive_score(bm25_norm, semantic_sim, cosine_low, cosine_high, doc, body)
                    } else if has_semantic {
                        BM25_WEIGHT * bm25_norm + SEMANTIC_WEIGHT * semantic_sim
                    } else {
                        bm25_norm // pure BM25 fallback
                    };

                    let match_reason = if let Some(&reason) = bm25_reasons.get(&node_id) {
                        if has_semantic && semantic_sim > 0.3 && bm25_norm < 0.01 {
                            "Semantic".to_string()
                        } else {
                            reason.to_string()
                        }
                    } else {
                        "Semantic".to_string()
                    };

                    let identity = Self::symbol_identity(&graph, node_id);
                    let group = evidence::match_group(evidence::match_kind(
                        query,
                        &symbol.name,
                        identity["qualifiedName"].as_str(),
                        &match_reason,
                    ));
                    let test = crate::domain::node_props::is_test_like(node);
                    // for a descriptive question test code follows other code in the non-exact group
                    let test_first_key = tests_last && test && group >= evidence::FUZZY_GROUP;
                    // a file node (named after the file) follows the declarations of
                    // its match group
                    let file = node.node_type == NodeType::CodeFile;
                    scored_results.push((
                        (group, file, test_first_key),
                        test,
                        SymbolMatch {
                            identity,
                            node_id,
                            symbol,
                            score,
                            match_reason,
                        },
                    ));
                }
            }
        }

        // exact qualified, exact simple name, name as words, declarations before
        // file nodes of the same group, for a descriptive question non-test before test code in the
        // non-exact group, then hybrid score descending; ties: non-test before test code,
        // then path, line and NodeId so the order is deterministic in a generation.
        scored_results.sort_by(|(ga, ta, a), (gb, tb, b)| {
            ga.cmp(gb)
                .then_with(|| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal))
                .then_with(|| ta.cmp(tb))
                .then_with(|| a.symbol.location.file.cmp(&b.symbol.location.file))
                .then_with(|| a.symbol.location.line.cmp(&b.symbol.location.line))
                .then_with(|| a.node_id.cmp(&b.node_id))
        });
        let exact_total = scored_results.iter().filter(|((group, _, _), _, _)| *group < evidence::FUZZY_GROUP).count();
        let mut scored_results: Vec<SymbolMatch> = scored_results.into_iter().map(|(_, _, m)| m).collect();
        if descriptive && has_semantic {
            self.promote_containers(&text_index, &graph, options, exact_total, &mut scored_results);
        }
        if !lexical_paths.is_empty() {
            super::lexical_files::fuse(&mut scored_results, exact_total, &lexical_paths, |m: &SymbolMatch| {
                graph.get_node(m.node_id).map(|n| node_props::path(n).to_owned()).unwrap_or_default()
            });
        }
        scored_results.truncate(options.limit);

        let query_time_ms = start.elapsed().as_millis() as u64;

        let embedding_status = if !self.are_embeddings_ready() {
            Some("Embeddings are building in the background. Semantic matching is temporarily unavailable — results are from name/text search only.".to_string())
        } else {
            None
        };

        SymbolSearchResult {
            results: scored_results,
            total_matches,
            exact_total,
            query_time_ms,
            embedding_status,
            lexical_words,
            lexical_files: grep_files,
        }
    }

    /// the type (class, struct, enum, trait, interface…) declaring a member, for every language:
    /// 1. the incoming `Contains` edge from a type node;
    /// 2. else the `parent_class` property (Go receiver, R6/Reference class, …) naming a type node;
    /// 3. else the qualifier of the member's qualified name (`T.m`, `T::m`: Rust `impl`) naming a type node.
    /// For 2 and 3 the type is looked for in the member's file, then in its directory (Go package, Rust module).
    fn container_type(text: &TextIndex, graph: &CodeGraph, member: NodeId) -> Option<NodeId> {
        let is_type = |id: NodeId| {
            graph.get_node(id).is_ok_and(|n| matches!(n.node_type, NodeType::Class | NodeType::Interface | NodeType::Type))
        };
        let node = graph.get_node(member).ok()?;
        if node.node_type == NodeType::CodeFile {
            return None;
        }
        let by_edge = graph.get_neighbors(member, Direction::Incoming).unwrap_or_default().into_iter().find(|owner| {
            is_type(*owner)
                && graph.get_edges_between(*owner, member).unwrap_or_default().iter()
                    .any(|e| graph.get_edge(*e).is_ok_and(|e| e.edge_type == EdgeType::Contains))
        });
        if by_edge.is_some() {
            return by_edge;
        }
        let file = node_props::path(node);
        let directory = std::path::Path::new(file).parent();
        // the type node named `simple` (with qualified name `qualified` when given), in the file, else the directory
        let lookup = |simple: &str, qualified: Option<&str>| -> Option<NodeId> {
            let candidates: Vec<NodeId> = text.nodes_named(simple).iter().copied().filter(|&id| {
                id != member && is_type(id) && graph.get_node(id).is_ok_and(|n| {
                    qualified.is_none_or(|q| n.properties.get_string("qualified_name").or_else(|| n.properties.get_string("name")) == Some(q))
                })
            }).collect();
            let path_of = |id: NodeId| graph.get_node(id).map(|n| node_props::path(n).to_owned()).unwrap_or_default();
            candidates.iter().copied().find(|&id| path_of(id) == file).or_else(|| {
                let same_dir: Vec<NodeId> = candidates.iter().copied()
                    .filter(|&id| std::path::Path::new(&path_of(id)).parent() == directory).collect();
                (same_dir.len() == 1).then(|| same_dir[0]) // an ambiguous directory proves nothing
            })
        };
        if let Some(owner) = node.properties.get_string("parent_class").filter(|o| !o.is_empty()) {
            let simple = owner.trim_start_matches('*').rsplit(['.', ':']).next().unwrap_or(owner);
            if let Some(found) = lookup(simple, None) {
                return Some(found);
            }
        }
        let qualified = node.properties.get_string("qualified_name")?;
        let cut = qualified.rfind("::").into_iter().chain(qualified.rfind('.')).max()?;
        let owner = &qualified[..cut];
        let simple = owner.rsplit(['.', ':']).next().filter(|s| !s.is_empty())?;
        lookup(simple, Some(owner))
    }

    /// for a descriptive question, the first type containing at least two of the first
    /// `max(limit, 10)` non-exact results moves right after its first member (entering the list if absent); at most
    /// one type per question, other results keep their relative order, exact groups are untouched.
    fn promote_containers(&self, text: &TextIndex, graph: &CodeGraph, options: &SearchOptions, exact: usize,
                          results: &mut Vec<SymbolMatch>) {
        let window = exact + options.limit.max(10);
        let mut order: Vec<NodeId> = Vec::new();
        let mut members: HashMap<NodeId, usize> = HashMap::new();
        for m in results.iter().take(window).skip(exact) {
            if let Some(owner) = Self::container_type(text, graph, m.node_id) {
                if !members.contains_key(&owner) { order.push(owner); }
                *members.entry(owner).or_default() += 1;
            }
        }
        if let Some(owner) = order.into_iter().find(|o| members[o] >= 2) {
            let Some(first) = results.iter().enumerate().skip(exact)
                .find(|(_, m)| Self::container_type(text, graph, m.node_id) == Some(owner)).map(|(i, _)| i) else { return };
            let promoted = match results.iter().position(|m| m.node_id == owner) {
                Some(at) if at <= first + 1 => return, // already above or right after its first member (or exact)
                Some(at) => { let mut m = results.remove(at); m.score = results[first].score; m }
                None => {
                    let Ok(node) = graph.get_node(owner) else { return };
                    let admitted = options.filters.admits(
                        &crate::domain::scope::relative_path(node_props::path(node)),
                        node.properties.get_string("language"),
                    ) && (options.symbol_types.is_empty() || options.symbol_types.iter().any(|st| matches!(
                        (st, &node.node_type),
                        (SymbolType::Class, NodeType::Class) | (SymbolType::Interface, NodeType::Interface)
                            | (SymbolType::Type, NodeType::Type))));
                    let Some(symbol) = self.node_to_symbol_info_opts(graph, owner, options.compact)
                        .filter(|s| admitted && (options.include_private || s.is_public)) else { return };
                    SymbolMatch { identity: Self::symbol_identity(graph, owner), node_id: owner, symbol,
                                  score: results[first].score, match_reason: "Semantic".to_string() }
                }
            };
            results.insert(first + 1, promoted);
        }
    }

    /// nodes whose simple name equals the query, or whose qualified name equals it
    /// or ends with it at a segment boundary (`::` and `.` equivalent), from the immutable name map;
    /// with a question of words, also the names made of exactly those words.
    fn exact_symbol_candidates(text: &TextIndex, graph: &CodeGraph, query: &str) -> Vec<NodeId> {
        let query = query.trim();
        let mut ids = text.nodes_named(query).to_vec();
        if let Some(words) = evidence::query_words(query) {
            ids.extend_from_slice(text.nodes_named_by_words(&words));
        }
        if let Some(simple) = evidence::query_simple_name(query) {
            ids.extend(text.nodes_named(&simple).iter().copied().filter(|&id| {
                graph
                    .get_node(id)
                    .ok()
                    .and_then(|node| node.properties.get_string("qualified_name"))
                    .is_some_and(|qualified| evidence::qualified_matches(query, qualified))
            }));
        }
        ids
    }

    /// Compute semantic similarity scores for all indexed symbols against a query.
    /// Returns empty map if vector engine or symbol vectors aren't available.
    async fn compute_semantic_scores(&self, query: &str) -> HashMap<NodeId, f32> {
        let engine = match self.vector_engine.read().await.clone() {
            Some(e) => e,
            None => return HashMap::new(),
        };

        let symbol_vecs = self.symbol_vectors.read().await;
        if symbol_vecs.is_empty() {
            return HashMap::new();
        }

        // Embed the query
        let query_vec = match engine.embed_query(query) {
            Ok(v) => v,
            Err(_) => return HashMap::new(),
        };

        // Brute-force cosine similarity against all symbol vectors; a symbol scores the
        // best of its parent and its children
        let children = self.child_vectors.read().await;
        // very low similarities are noise
        Probe::new(&query_vec).scan(&symbol_vecs, &children, 0.1, |_| true, None).into_iter().collect()
    }

    /// Find code by imported libraries/modules.
    pub async fn find_by_imports(
        &self,
        library: &str,
        options: &ImportSearchOptions,
    ) -> Vec<SymbolMatch> {
        let import_index = self.import_index.read().await;
        let graph = self.graph.read().await;

        let mut matching_nodes = Vec::new();

        match options.match_mode {
            ImportMatchMode::Exact => {
                if let Some(nodes) = import_index.get(library) {
                    matching_nodes.extend(nodes.iter().copied());
                }
            }
            ImportMatchMode::Prefix => {
                for (module, nodes) in import_index.iter() {
                    if module.starts_with(library) {
                        matching_nodes.extend(nodes.iter().copied());
                    }
                }
            }
            ImportMatchMode::Fuzzy => {
                let library_lower = library.to_lowercase();
                for (module, nodes) in import_index.iter() {
                    if module.to_lowercase().contains(&library_lower) {
                        matching_nodes.extend(nodes.iter().copied());
                    }
                }
            }
        }

        // Convert to SymbolMatch
        matching_nodes
            .into_iter()
            .filter_map(|node_id| {
                self.node_to_symbol_info(&graph, node_id)
                    .map(|symbol| SymbolMatch {
                        identity: Self::symbol_identity(&graph, node_id),
                        node_id,
                        symbol,
                        score: 1.0, // No ranking for import-based search
                        match_reason: format!("imports {library}"),
                    })
            })
            .collect()
    }

    /// the declarations carrying an annotation (`annotation_uses`, resolved names in
    /// `annotation_types`). A qualified query matches a resolved or written qualified name exactly; a simple one
    /// the last segment; `contains` matches a case-insensitive substring. Every use lists its annotated element.
    pub async fn find_by_annotation(&self, annotation: &str, contains: bool, limit: usize) -> serde_json::Value {
        let graph = self.graph.read().await;
        let query = annotation.trim().trim_start_matches('@').to_owned();
        let lower = query.to_lowercase();
        let written = |text: &str| -> String {
            let text = text.trim().trim_start_matches('@');
            text[..text.find('(').unwrap_or(text.len())].chars().filter(|c| !c.is_whitespace()).collect()
        };
        // the last segment of a name in any language: `a.b.C`, `A\B\C` (PHP), `a::C` (Rust, C++), `Base.@kwdef` (Julia)
        let leaf = |name: &str| -> String { name.rsplit(['.', '\\', ':']).next().unwrap_or(name).trim_start_matches('@').to_owned() };
        let qualified_query = query.contains(['.', '\\', ':']);
        let matches = |name: &str| {
            if contains {
                name.to_lowercase().contains(&lower)
            } else if qualified_query {
                name == query
            } else {
                leaf(name) == query
            }
        };
        let mut results = Vec::new();
        let mut ids: Vec<NodeId> = graph
            .iter_nodes()
            .filter(|(_, n)| n.properties.get_string("annotation_uses").is_some())
            .map(|(id, _)| id)
            .collect();
        ids.sort();
        for id in ids {
            let Ok(node) = graph.get_node(id) else { continue };
            let resolved = node.properties.get_string_list_compat("annotation_types").unwrap_or_default();
            let uses: Vec<serde_json::Value> =
                serde_json::from_str(node.properties.get_string("annotation_uses").unwrap_or("[]")).unwrap_or_default();
            // a use matches by its written name, or by the qualified name its simple name resolved to
            let selected: Vec<serde_json::Value> = uses
                .into_iter()
                .filter(|u| {
                    let name = written(u["annotation"].as_str().unwrap_or(""));
                    let qualified = u["qualified"].as_str().unwrap_or("");
                    // `target`: the module or type an attribute names (Elixir `@behaviour B`, `@impl B`, `@derive P`)
                    let target = u["target"].as_str().unwrap_or("");
                    matches(&name)
                        || (!qualified.is_empty() && matches(qualified))
                        || (!target.is_empty() && matches(target))
                        || resolved.iter().any(|r| leaf(r) == leaf(&name) && matches(r))
                })
                .collect();
            if selected.is_empty() {
                continue;
            }
            let Some(symbol) = self.node_to_symbol_info(&graph, id) else { continue };
            results.push(serde_json::json!({
                "node_id": id, "symbol": symbol, "identity": Self::symbol_identity(&graph, id),
                "uses": selected, "annotationTypes": resolved,
            }));
        }
        let total = results.len();
        results.truncate(limit);
        // the repository declarations of the annotation: a Java `@interface` of that name, and every target of an
        // annotation, decorator or attribute edge whose written name matches
        let mut declared: std::collections::BTreeSet<NodeId> = graph
            .iter_nodes()
            .filter(|(_, n)| {
                n.node_type == codegraph::NodeType::Interface
                    && n.properties.get_string_list_compat("attributes").unwrap_or_default().iter().any(|a| a == "annotation")
                    && n.properties.get_string("name").is_some_and(|name| matches(name))
            })
            .map(|(id, _)| id)
            .collect();
        for (_, e) in graph.iter_edges().filter(|(_, e)| e.edge_type == codegraph::EdgeType::References) {
            let annotation = e.properties.get_string("resolver").is_some_and(|r| {
                r.ends_with("_annotation_v1") || r.ends_with("_decorator_v1") || r.ends_with("_attribute_v1")
            });
            if annotation && e.properties.get_string("binding").is_some_and(|b| matches(b)) {
                declared.insert(e.target_id);
            }
        }
        let declarations: Vec<serde_json::Value> = declared
            .into_iter()
            .filter_map(|id| self.node_to_symbol_info(&graph, id).map(|s| serde_json::json!({"node_id": id, "symbol": s})))
            .collect();
        serde_json::json!({
            "annotation": query, "matchMode": if contains { "contains" } else { "exact" },
            "results": results, "total": total, "returned": total.min(limit), "truncated": total > limit,
            "declarations": declarations,
            "coverage": "annotations, decorators, attributes and metadata (Java, Kotlin, Scala, Groovy, Dart, Swift, Python, TypeScript/JavaScript, C#, PHP, Rust, Julia macros, Elixir module attributes, Clojure metadata, Haskell deriving/pragmas, Go struct tags, Perl sub attributes, C/C++/Objective-C attributes) on types, methods/functions, fields (element field:<name>), parameters (element parameter:<name>) and modules; repository declarations linked where the language declares them in code",
        })
    }

    fn symbol_identity(graph: &CodeGraph, id: NodeId) -> serde_json::Value {
        let Ok(node) = graph.get_node(id) else {
            return serde_json::Value::Null;
        };
        serde_json::json!({"qualifiedName":node.properties.get_string("qualified_name").or_else(||node.properties.get_string("name")),
            "owner":node.properties.get_string("owner"),"language":node.properties.get_string("language"),
            "syntacticDiscriminator":node.properties.get_int("syntactic_discriminator")})
    }

    /// Get direct callers of a function.
    pub async fn get_callers(&self, node_id: NodeId, depth: u32) -> Vec<CallInfo> {
        let caller_index = self.caller_index.read().await;
        let graph = self.graph.read().await;

        self.get_call_chain(&graph, &caller_index, node_id, depth, true)
    }

    /// Get direct callees of a function.
    pub async fn get_callees(&self, node_id: NodeId, depth: u32) -> Vec<CallInfo> {
        let callee_index = self.callee_index.read().await;
        let graph = self.graph.read().await;

        self.get_call_chain(&graph, &callee_index, node_id, depth, false)
    }

    /// Traverse the graph from a starting node with filters.
    pub async fn traverse_graph(
        &self,
        start_node: NodeId,
        direction: TraversalDirection,
        max_depth: u32,
        filter: &TraversalFilter,
    ) -> Vec<TraversalNode> {
        let graph = self.graph.read().await;
        let mut results = Vec::new();
        let mut visited = HashSet::new();
        let mut queue: VecDeque<(NodeId, u32, Vec<NodeId>, String)> = VecDeque::new();

        queue.push_back((start_node, 0, vec![start_node], String::new()));
        visited.insert(start_node);

        let codegraph_direction = match direction {
            TraversalDirection::Outgoing => Direction::Outgoing,
            TraversalDirection::Incoming => Direction::Incoming,
            TraversalDirection::Both => Direction::Both,
        };

        while let Some((current, depth, path, incoming_edge_type)) = queue.pop_front() {
            if depth > max_depth {
                break;
            }

            // Phase 1: Add matching nodes to results (skip the start node)
            if depth > 0 && results.len() < filter.max_nodes {
                if let Ok(node) = graph.get_node(current) {
                    let type_matches = filter.symbol_types.is_empty()
                        || filter.symbol_types.iter().any(|st| {
                            matches!(
                                (st, &node.node_type),
                                (SymbolType::Function, NodeType::Function)
                                    | (SymbolType::Class, NodeType::Class)
                                    | (SymbolType::Variable, NodeType::Variable)
                                    | (SymbolType::Module, NodeType::Module)
                                    | (SymbolType::Interface, NodeType::Interface)
                                    | (SymbolType::Type, NodeType::Type)
                            )
                        });

                    if type_matches {
                        if let Some(symbol) = self.node_to_symbol_info(&graph, current) {
                            results.push(TraversalNode {
                                node_id: current,
                                depth,
                                path: path.clone(),
                                edge_type: incoming_edge_type.clone(),
                                symbol,
                            });
                        }
                    }
                }
            }

            // Phase 2: Always expand neighbors (edge type filter still applies)
            if let Ok(neighbors) = graph.get_neighbors(current, codegraph_direction) {
                for neighbor in neighbors {
                    if visited.contains(&neighbor) {
                        continue;
                    }

                    // Resolve all edge types between the two nodes
                    let edge_types_between = Self::resolve_edge_types(&graph, current, neighbor, codegraph_direction);

                    // Apply edge type filter
                    if !filter.edge_types.is_empty() {
                        let any_match = edge_types_between.iter().any(|et| {
                            filter
                                .edge_types
                                .iter()
                                .any(|ft| ft.eq_ignore_ascii_case(et))
                        });
                        if !any_match {
                            continue;
                        }
                    }

                    // Use first matching edge type for the record
                    let edge_type_str = if filter.edge_types.is_empty() {
                        edge_types_between.into_iter().next().unwrap_or_default()
                    } else {
                        edge_types_between
                            .into_iter()
                            .find(|et| {
                                filter
                                    .edge_types
                                    .iter()
                                    .any(|ft| ft.eq_ignore_ascii_case(et))
                            })
                            .unwrap_or_default()
                    };

                    visited.insert(neighbor);
                    let mut new_path = path.clone();
                    new_path.push(neighbor);
                    queue.push_back((neighbor, depth + 1, new_path, edge_type_str));
                }
            }
        }

        results
    }

    /// the types of the edges joining `a` (the node being expanded) to `b` in the
    /// direction of the visit: `a -> b` outgoing, `b -> a` incoming, both for `Both`. An edge of the opposite direction
    /// never decides the type (a nested class `Contains`ed by the interface it `Implements`).
    fn resolve_edge_types(
        graph: &CodeGraph,
        a: codegraph::NodeId,
        b: codegraph::NodeId,
        direction: Direction,
    ) -> Vec<String> {
        let pairs: &[(NodeId, NodeId)] = match direction {
            Direction::Outgoing => &[(a, b)],
            Direction::Incoming => &[(b, a)],
            Direction::Both => &[(a, b), (b, a)],
        };
        let mut types = Vec::new();
        for &(from, to) in pairs {
            for eid in graph.get_edges_between(from, to).unwrap_or_default() {
                if let Ok(edge) = graph.get_edge(eid) {
                    types.push(edge.edge_type.to_string());
                }
            }
        }
        types
    }

    /// Get detailed information about a symbol.
    pub async fn get_symbol_info(&self, node_id: NodeId) -> Option<DetailedSymbolInfo> {
        let graph = self.graph.read().await;
        let caller_index = self.caller_index.read().await;
        let callee_index = self.callee_index.read().await;

        let node = graph.get_node(node_id).ok()?;
        let symbol = self.node_to_symbol_info(&graph, node_id)?;

        // Get callers and callees
        let callers = self.get_call_chain(&graph, &caller_index, node_id, 1, true);
        let callees = self.get_call_chain(&graph, &callee_index, node_id, 1, false);

        // Count references
        let reference_count = graph
            .get_neighbors(node_id, Direction::Incoming)
            .map(|n| n.len())
            .unwrap_or(0);

        // Get complexity if available
        let complexity = node.properties.get_int("complexity").map(|c| c as u32);

        // Get lines of code
        let lines_of_code = {
            let start_line = node_props::line_start(node) as i64;
            let end_line = node_props::line_end(node) as i64;
            (end_line - start_line + 1).max(1) as usize
        };

        // Check if public — fall back to visibility string when booleans are absent
        let is_public = node_props::is_public(node);

        // Check if deprecated
        let is_deprecated = node.properties.get_bool("deprecated").unwrap_or(false);

        // Collect dependencies (outgoing import edges)
        let mut dependencies = Vec::new();
        if let Ok(neighbors) = graph.get_neighbors(node_id, Direction::Outgoing) {
            for neighbor_id in neighbors {
                if let Ok(edges) = graph.get_edges_between(node_id, neighbor_id) {
                    let is_import = edges.iter().any(|eid| {
                        graph.get_edge(*eid).is_ok_and(|e| {
                            matches!(e.edge_type, EdgeType::Imports | EdgeType::ImportsFrom)
                        })
                    });
                    if is_import {
                        if let Ok(target) = graph.get_node(neighbor_id) {
                            let name = node_props::name(target).to_string();
                            if !name.is_empty() && !dependencies.contains(&name) {
                                dependencies.push(name);
                            }
                        }
                    }
                }
            }
        }

        // Collect dependents (incoming import edges)
        let mut dependents = Vec::new();
        if let Ok(neighbors) = graph.get_neighbors(node_id, Direction::Incoming) {
            for neighbor_id in neighbors {
                if let Ok(edges) = graph.get_edges_between(neighbor_id, node_id) {
                    let is_import = edges.iter().any(|eid| {
                        graph.get_edge(*eid).is_ok_and(|e| {
                            matches!(e.edge_type, EdgeType::Imports | EdgeType::ImportsFrom)
                        })
                    });
                    if is_import {
                        if let Ok(source) = graph.get_node(neighbor_id) {
                            let name = node_props::name(source).to_string();
                            if !name.is_empty() && !dependents.contains(&name) {
                                dependents.push(name);
                            }
                        }
                    }
                }
            }
        }

        // Detect test associations by checking if any caller is a test node
        let has_tests = callers.iter().any(|caller| {
            graph.get_node(caller.node_id).is_ok_and(|n| {
                let name = node_props::name(n);
                let path = node_props::path(n);
                name.starts_with("test_")
                    || name.ends_with("_test")
                    || name.contains("test ")
                    || path.contains("/test")
                    || path.contains("/tests")
            })
        });

        Some(DetailedSymbolInfo {
            symbol,
            callers,
            callees,
            dependencies,
            dependents,
            complexity,
            lines_of_code,
            has_tests,
            is_public,
            is_deprecated,
            reference_count,
        })
    }

    /// Find functions by signature patterns.
    pub async fn find_by_signature(
        &self,
        pattern: &SignaturePattern,
        limit: Option<usize>,
    ) -> Vec<SymbolMatch> {
        let graph = self.graph.read().await;
        let mut results = Vec::new();

        // Compile regex from name pattern, converting glob wildcards to regex
        let name_regex = pattern.name_pattern.as_ref().and_then(|p| {
            let regex_str = Self::glob_to_anchored_regex(p);
            regex::Regex::new(&regex_str).ok()
        });

        let mut matching = Vec::new();
        for (node_id, node) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::Function) {
            let name = node_props::name(node);

            // Check name pattern
            if let Some(ref regex) = name_regex {
                let local_name = name.rsplit("::").next().unwrap_or(name);
                if !regex.is_match(name) && !regex.is_match(local_name) {
                    continue;
                }
            }

            let signature = node.properties.get_string("signature").unwrap_or("");

            // Check return type
            if let Some(ref expected_return) = pattern.return_type {
                let actual_return = node.properties.get_string("return_type").unwrap_or("");
                // Fall back to extracting return type from signature
                let actual_return = if actual_return.is_empty() {
                    Self::extract_return_type_from_signature(signature)
                } else {
                    actual_return.to_string()
                };
                if !self.type_matches(&actual_return, expected_return) {
                    continue;
                }
            }

            // Check parameter count
            if let Some((min, max)) = pattern.param_count {
                // Try stored param_count first, fall back to parsing from signature
                let param_count = if let Some(count) = node.properties.get_int("param_count") {
                    count as usize
                } else {
                    Self::count_params_from_signature(signature)
                };
                if param_count < min || param_count > max {
                    continue;
                }
            }

            // Check modifiers
            if !pattern.modifiers.is_empty() {
                let visibility = node.properties.get_string("visibility").unwrap_or("");
                let mut all_modifiers_match = true;
                for modifier in &pattern.modifiers {
                    let has_modifier = match modifier.as_str() {
                        "async" => node.properties.get_bool("is_async").unwrap_or(false),
                        "public" | "pub" => {
                            node.properties
                                .get_bool("is_public")
                                .or_else(|| node.properties.get_bool("exported"))
                                .unwrap_or(false)
                                || visibility == "public"
                                || visibility == "pub"
                        }
                        "private" => {
                            visibility == "private"
                                || (!node
                                    .properties
                                    .get_bool("is_public")
                                    .or_else(|| node.properties.get_bool("exported"))
                                    .unwrap_or(false)
                                    && visibility != "public"
                                    && visibility != "pub"
                                    && !visibility.is_empty())
                        }
                        "protected" => visibility == "protected",
                        "static" => node.properties.get_bool("is_static").unwrap_or(false),
                        "const" => node.properties.get_bool("is_const").unwrap_or(false),
                        _ => false,
                    };
                    if !has_modifier {
                        all_modifiers_match = false;
                        break;
                    }
                }
                if !all_modifiers_match {
                    continue;
                }
            }

            matching.push((node_id, node));
        }

        // by file and line, so that a limit always keeps the same ones
        for (node_id, _) in node_props::in_location_order(matching) {
            // Build symbol info for matching function
            if let Some(symbol) = self.node_to_symbol_info(&graph, node_id) {
                let match_reason = self.build_signature_match_reason(pattern);
                results.push(SymbolMatch {
                    identity: Self::symbol_identity(&graph, node_id),
                    node_id,
                    symbol,
                    score: 1.0, // All matches are equally relevant for signature search
                    match_reason,
                });

                // Check limit and return early if reached
                if let Some(max) = limit {
                    if results.len() >= max {
                        return results;
                    }
                }
            }
        }

        results
    }

    /// Check if actual type matches expected type pattern.
    fn type_matches(&self, actual: &str, expected: &str) -> bool {
        // Handle exact match
        if actual == expected {
            return true;
        }

        // Handle primitive type aliases
        let actual_normalized = match actual.to_lowercase().as_str() {
            "boolean" => "bool",
            "integer" | "int" | "i32" | "i64" => "int",
            "string" | "str" | "&str" => "string",
            "void" | "()" | "none" | "null" => "void",
            _ => actual,
        };

        let expected_normalized = match expected.to_lowercase().as_str() {
            "boolean" => "bool",
            "integer" | "int" | "i32" | "i64" => "int",
            "string" | "str" | "&str" => "string",
            "void" | "()" | "none" | "null" => "void",
            _ => expected,
        };

        if actual_normalized == expected_normalized {
            return true;
        }

        // Handle wildcard patterns (e.g., "Result<*, *>")
        if expected.contains('*') {
            let pattern = expected.replace('*', ".*");
            if let Ok(regex) = regex::Regex::new(&format!("^{pattern}$")) {
                return regex.is_match(actual);
            }
        }

        // Handle generic type prefix matching: "Result" matches "Result<T, E>"
        if actual.starts_with(expected) && actual[expected.len()..].starts_with('<') {
            return true;
        }

        // Case-insensitive prefix matching for the base type
        let actual_base = actual.split('<').next().unwrap_or(actual).trim();
        let expected_base = expected.split('<').next().unwrap_or(expected).trim();
        if !actual_base.is_empty()
            && !expected_base.is_empty()
            && actual_base.eq_ignore_ascii_case(expected_base)
        {
            return true;
        }

        false
    }

    /// Convert a name pattern to an anchored regex.
    /// Detects whether the input is a glob pattern or regex:
    /// - Glob: standalone `*` (not preceded by `.`), `?` wildcards
    /// - Regex: `.*`, `\w`, `[`, `(`, `|`, `+`, `{`
    ///
    /// Both get anchored to match the full name.
    fn glob_to_anchored_regex(pattern: &str) -> String {
        // Detect if this is regex syntax (contains regex-specific constructs)
        let is_regex = pattern.contains(".*")
            || pattern.contains("\\w")
            || pattern.contains("\\d")
            || pattern.contains('(')
            || pattern.contains('|')
            || pattern.contains('[')
            || pattern.contains('+')
            || pattern.contains('{');

        if is_regex {
            // Already regex — just anchor it if not already anchored
            let anchored = if pattern.starts_with('^') && pattern.ends_with('$') {
                pattern.to_string()
            } else if pattern.starts_with('^') {
                format!("{pattern}$")
            } else if pattern.ends_with('$') {
                format!("^{pattern}")
            } else {
                format!("^(?:{pattern})$")
            };
            return anchored;
        }

        // Glob mode: convert glob wildcards to regex
        let mut regex = String::with_capacity(pattern.len() + 4);
        regex.push('^');
        for ch in pattern.chars() {
            match ch {
                '*' => regex.push_str(".*"),
                '?' => regex.push('.'),
                '.' | '^' | '$' | '\\' | '/' => {
                    regex.push('\\');
                    regex.push(ch);
                }
                _ => regex.push(ch),
            }
        }
        regex.push('$');
        regex
    }

    /// Count parameters from a function signature string.
    /// Handles `fn foo()` (0 params), `fn foo(a: i32)` (1 param),
    /// `fn foo(a: i32, b: String)` (2 params), etc.
    /// Also handles `self`/`&self`/`&mut self` — not counted as params.
    fn count_params_from_signature(signature: &str) -> usize {
        // Find the parameter list between first ( and matching )
        let paren_start = match signature.find('(') {
            Some(pos) => pos,
            None => return 0,
        };

        // Find matching closing paren, accounting for nested parens/generics
        let chars: Vec<char> = signature.chars().collect();
        let mut depth = 0;
        let mut paren_end = None;
        for (i, &ch) in chars.iter().enumerate().skip(paren_start) {
            match ch {
                '(' | '<' => depth += 1,
                ')' | '>' => {
                    depth -= 1;
                    if depth == 0 && ch == ')' {
                        paren_end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }

        let paren_end = match paren_end {
            Some(pos) => pos,
            None => return 0,
        };

        let params_str: String = chars[paren_start + 1..paren_end].iter().collect();
        let params_str = params_str.trim();

        if params_str.is_empty() {
            return 0;
        }

        // Split by commas at top-level (not inside <> or ())
        let mut count: usize = 0;
        let mut depth = 0;
        let mut has_content = false;
        for ch in params_str.chars() {
            match ch {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => depth -= 1,
                ',' if depth == 0 => {
                    if has_content {
                        count += 1;
                    }
                    has_content = false;
                    continue;
                }
                _ if !ch.is_whitespace() => has_content = true,
                _ => {}
            }
        }
        if has_content {
            count += 1;
        }

        // Subtract self/&self/&mut self (Rust methods)
        let first_param = params_str.split(',').next().unwrap_or("").trim();
        if first_param == "self"
            || first_param == "&self"
            || first_param == "&mut self"
            || first_param.starts_with("self:")
        {
            count = count.saturating_sub(1);
        }

        count
    }

    /// Extract return type from a function signature string.
    fn extract_return_type_from_signature(signature: &str) -> String {
        // Rust: `fn foo(args) -> ReturnType`
        if let Some(pos) = signature.rfind("->") {
            let ret = signature[pos + 2..].trim();
            // Strip trailing braces/semicolons
            let ret = ret.trim_end_matches(|c: char| c == '{' || c == ';' || c.is_whitespace());
            if !ret.is_empty() {
                return ret.to_string();
            }
        }

        // TypeScript/Java: `function foo(args): ReturnType` or type annotation after `)`
        // Find closing paren, then look for `: Type`
        if let Some(paren_pos) = signature.rfind(')') {
            let after_paren = &signature[paren_pos + 1..];
            if let Some(colon_pos) = after_paren.find(':') {
                let ret = after_paren[colon_pos + 1..].trim();
                let ret = ret.trim_end_matches(|c: char| c == '{' || c == ';' || c.is_whitespace());
                if !ret.is_empty() {
                    return ret.to_string();
                }
            }
        }

        String::new()
    }

    /// Build a human-readable match reason for signature search.
    fn build_signature_match_reason(&self, pattern: &SignaturePattern) -> String {
        let mut parts = Vec::new();

        if let Some(ref name_pattern) = pattern.name_pattern {
            parts.push(format!("name matches /{name_pattern}/"));
        }
        if let Some(ref return_type) = pattern.return_type {
            parts.push(format!("returns {return_type}"));
        }
        if let Some((min, max)) = pattern.param_count {
            if min == max {
                parts.push(format!("{min} parameters"));
            } else {
                parts.push(format!("{min}-{max} parameters"));
            }
        }
        if !pattern.modifiers.is_empty() {
            let mods = pattern.modifiers.join(", ");
            parts.push(format!("modifiers: {mods}"));
        }

        if parts.is_empty() {
            "Signature match".to_string()
        } else {
            parts.join(", ")
        }
    }

    /// Find entry points in the codebase.
    pub async fn find_entry_points(&self, entry_types: &[EntryType]) -> Vec<EntryPoint> {
        self.find_entry_points_opts(entry_types, false, None).await
    }

    /// Find entry points with compact option and optional limit.
    pub async fn find_entry_points_opts(
        &self,
        entry_types: &[EntryType],
        compact: bool,
        limit: Option<usize>,
    ) -> Vec<EntryPoint> {
        let graph = self.graph.read().await;
        let mut results = Vec::new();

        let wanted = |node: &codegraph::Node| {
            self.detect_entry_type(node, node_props::name(node))
                .filter(|et| entry_types.is_empty() || entry_types.contains(et))
        };
        let found = graph.iter_nodes().filter(|(_, node)| node.node_type == NodeType::Function && wanted(node).is_some());
        // by file and line, so that a limit always keeps the same ones
        for (node_id, node) in node_props::in_location_order(found) {
            if let Some(et) = wanted(node) {
                if let Some(symbol) = self.node_to_symbol_info_opts(&graph, node_id, compact) {
                    // In compact mode, also truncate description
                    let description = if compact {
                        None
                    } else {
                        node.properties
                            .get_string("doc")
                            .map(|s| truncate_string(s, MAX_SIGNATURE_LENGTH))
                    };

                    results.push(EntryPoint {
                        node_id,
                        entry_type: et,
                        route: node.properties.get_string("route").map(|s| s.to_string()),
                        route_metadata: node
                            .properties
                            .get_string("route_metadata")
                            .and_then(|s| serde_json::from_str(s).ok()),
                        method: node
                            .properties
                            .get_string("http_method")
                            .map(|s| s.to_string()),
                        description,
                        symbol,
                    });

                    // Check limit and return early if reached
                    if let Some(max) = limit {
                        if results.len() >= max {
                            return results;
                        }
                    }
                }
            }
        }

        results
    }

    // Helper methods

    /// Convert a node to SymbolInfo with default options (truncated signatures)
    fn node_to_symbol_info(&self, graph: &CodeGraph, node_id: NodeId) -> Option<SymbolInfo> {
        self.node_to_symbol_info_opts(graph, node_id, false)
    }

    /// Convert a node to SymbolInfo with options
    /// - compact: if true, omit signature and docstring entirely
    /// - if false, truncate signature to MAX_SIGNATURE_LENGTH
    fn node_to_symbol_info_opts(
        &self,
        graph: &CodeGraph,
        node_id: NodeId,
        compact: bool,
    ) -> Option<SymbolInfo> {
        let node = graph.get_node(node_id).ok()?;

        let name = node.properties.get_string("name")?.to_string();
        let kind = format!("{}", node.node_type);

        // Use canonical property accessors (with fallback for old-style keys)
        let line = node_props::line_start(node).max(1);
        let column = node_props::col_start_from_props(&node.properties);
        let end_line = {
            let e = node_props::line_end(node);
            if e == 0 {
                line
            } else {
                e
            }
        };
        let end_column = node_props::col_end_from_props(&node.properties);

        let file = node_props::path(node).to_string();

        let location = SymbolLocation {
            file,
            line,
            column,
            end_line,
            end_column,
        };

        // In compact mode, omit signature and docstring
        // Otherwise, truncate signature to prevent huge responses
        let (signature, docstring) = if compact {
            (None, None)
        } else {
            let sig = node
                .properties
                .get_string("signature")
                .map(|s| truncate_string(s, MAX_SIGNATURE_LENGTH));
            let doc = node
                .properties
                .get_string("doc")
                .map(|s| truncate_string(s, MAX_SIGNATURE_LENGTH));
            (sig, doc)
        };

        let is_public = node_props::is_public(node);

        let visibility = node
            .properties
            .get_string("visibility")
            .unwrap_or(if is_public { "public" } else { "private" })
            .to_string();

        Some(SymbolInfo {
            name,
            kind,
            location,
            signature,
            docstring,
            is_public,
            visibility,
        })
    }

    fn get_call_chain(
        &self,
        graph: &CodeGraph,
        index: &HashMap<NodeId, Vec<NodeId>>,
        start: NodeId,
        max_depth: u32,
        incoming: bool,
    ) -> Vec<CallInfo> {
        let mut results = Vec::new();
        let mut visited = HashSet::new();
        let mut queue: VecDeque<(NodeId, NodeId, u32)> = VecDeque::new();
        // (owner, lambda) pairs queued as the enclosing owner of a lambda caller
        let mut owners: HashSet<(NodeId, NodeId)> = HashSet::new();
        // (callee, closure) pairs queued from a closure of the expanded node
        let mut through: HashSet<(NodeId, NodeId)> = HashSet::new();
        // (caller, overridden declaration) pairs queued through virtual dispatch
        let mut dispatch: HashSet<(NodeId, NodeId)> = HashSet::new();

        if let Some(direct) = index.get(&start) {
            for &node_id in direct {
                queue.push_back((node_id, start, 1));
            }
        }
        if !incoming {
            Self::queue_closure_callees(graph, index, start, 1, &visited, &mut through, &mut queue);
        } else if max_depth >= 1 {
            Self::queue_dispatch_callers(graph, index, start, 1, &visited, &mut dispatch, &mut queue);
        }

        while let Some((current, previous, depth)) = queue.pop_front() {
            if depth > max_depth || visited.contains(&current) {
                continue;
            }
            visited.insert(current);

            if let Some(symbol) = self.node_to_symbol_info(graph, current) {
                let (caller, callee) = if incoming {
                    (current, previous)
                } else {
                    (previous, current)
                };
                let mut call_site = SymbolLocation {
                    file: String::new(),
                    line: 0,
                    end_line: 0,
                    column: 0,
                    end_column: 0,
                };
                let call_sites = Self::pair_call_sites(graph, caller, callee);
                // the representative is the first call line of the pair (`call_sites` is by line)
                let first_line = call_sites.iter().find_map(|site| site["line"].as_u64().and_then(|line| u32::try_from(line).ok()));
                if let Some(line) = first_line {
                    if let Some(caller_symbol) = self.node_to_symbol_info(graph, caller) {
                        call_site = caller_symbol.location;
                        call_site.line = line;
                        call_site.end_line = line;
                    }
                }
                // Check edge properties for ops struct metadata
                let (via_ops_struct, ops_field) =
                    Self::get_ops_struct_from_edge(graph, current, previous);

                let resolution_status = graph
                    .get_edges_between(caller, callee)
                    .unwrap_or_default()
                    .iter()
                    .any(|id| {
                        graph.get_edge(*id).is_ok_and(|edge| {
                            edge.edge_type == EdgeType::Calls
                                && edge.properties.get_int("resolver_evidence_version") == Some(1)
                        })
                    });
                let via_override = dispatch.contains(&(current, previous)).then_some(previous);
                results.push(CallInfo {
                    call_sites,
                    resolution_status: if via_override.is_some() {
                        "resolved_via_override"
                    } else if resolution_status {
                        "resolved_static"
                    } else if owners.contains(&(current, previous)) {
                        "enclosing_owner"
                    } else {
                        "legacy_unverified"
                    }
                    .into(),
                    node_id: current,
                    symbol: symbol.clone(),
                    call_site,
                    depth,
                    via_ops_struct,
                    ops_field,
                    via_closure: (owners.contains(&(current, previous)) || through.contains(&(current, previous)))
                        .then_some(previous),
                    via_override,
                });
            }

            // a closure caller's owner is at the same depth (the closure is part of
            // its body, not a call level); processed next so that it keeps this depth
            if incoming {
                if let Some(owner) = Self::lambda_owner(graph, current) {
                    if !visited.contains(&owner) && owners.insert((owner, current)) {
                        queue.push_front((owner, current, depth));
                    }
                }
            }

            // Continue to next depth if needed
            if depth < max_depth {
                if let Some(next_level) = index.get(&current) {
                    for &node_id in next_level {
                        if !visited.contains(&node_id) {
                            queue.push_back((node_id, current, depth + 1));
                        }
                    }
                }
                if !incoming {
                    Self::queue_closure_callees(graph, index, current, depth + 1, &visited, &mut through, &mut queue);
                } else {
                    Self::queue_dispatch_callers(graph, index, current, depth + 1, &visited, &mut dispatch, &mut queue);
                }
            }
        }

        results
    }

    /// the declarations `function` overrides or implements — functions with its
    /// simple name contained in an ancestor (transitive outgoing `Extends`/`Implements`) of a type that contains it.
    fn overridden_declarations(graph: &CodeGraph, function: NodeId) -> Vec<NodeId> {
        const MAX_ANCESTORS: usize = 256;
        let Ok(node) = graph.get_node(function) else { return Vec::new() };
        if node.node_type != NodeType::Function {
            return Vec::new();
        }
        let simple = crate::domain::node_props::simple_callee_name(crate::domain::node_props::name(node));
        if simple.is_empty() {
            return Vec::new();
        }
        let is_type = |id: NodeId| {
            graph.get_node(id).is_ok_and(|n| matches!(n.node_type, NodeType::Class | NodeType::Interface | NodeType::Type))
        };
        let edge_between = |from: NodeId, to: NodeId, kinds: &[EdgeType]| {
            graph.get_edges_between(from, to).unwrap_or_default().iter().any(|id| graph.get_edge(*id).is_ok_and(|e| kinds.contains(&e.edge_type)))
        };
        let owners: Vec<NodeId> = graph
            .get_neighbors(function, Direction::Incoming)
            .unwrap_or_default()
            .into_iter()
            .filter(|owner| is_type(*owner) && edge_between(*owner, function, &[EdgeType::Contains]))
            .collect();
        let mut seen: HashSet<NodeId> = owners.iter().copied().collect();
        let mut queue: VecDeque<NodeId> = owners.into_iter().collect();
        let mut out = Vec::new();
        while let Some(current) = queue.pop_front() {
            for parent in graph.get_neighbors(current, Direction::Outgoing).unwrap_or_default() {
                if seen.len() >= MAX_ANCESTORS || seen.contains(&parent) || !is_type(parent) {
                    continue;
                }
                if !edge_between(current, parent, &[EdgeType::Extends, EdgeType::Implements]) {
                    continue;
                }
                seen.insert(parent);
                queue.push_back(parent);
                for member in graph.get_neighbors(parent, Direction::Outgoing).unwrap_or_default() {
                    if member == function || out.contains(&member) || !edge_between(parent, member, &[EdgeType::Contains]) {
                        continue;
                    }
                    let Ok(m) = graph.get_node(member) else { continue };
                    if m.node_type == NodeType::Function
                        && crate::domain::node_props::simple_callee_name(crate::domain::node_props::name(m)) == simple
                    {
                        out.push(member);
                    }
                }
            }
        }
        out
    }

    /// queue the resolved callers of the declarations `current` overrides, as
    /// possible callers of `current` at `depth` (recorded in `dispatch` as (caller, declaration)).
    fn queue_dispatch_callers(
        graph: &CodeGraph,
        index: &HashMap<NodeId, Vec<NodeId>>,
        current: NodeId,
        depth: u32,
        visited: &HashSet<NodeId>,
        dispatch: &mut HashSet<(NodeId, NodeId)>,
        queue: &mut VecDeque<(NodeId, NodeId, u32)>,
    ) {
        for declaration in Self::overridden_declarations(graph, current) {
            for &caller in index.get(&declaration).map(Vec::as_slice).unwrap_or_default() {
                if caller != current && !visited.contains(&caller) && dispatch.insert((caller, declaration)) {
                    queue.push_back((caller, declaration, depth));
                }
            }
        }
    }

    /// a closure node — synthetic `Function` with `execution_scope_kind`
    /// `lambda`/`anonymous_method` (C#) or `closure` (Go); or `synthetic_kind` `closure`
    /// (Clojure `fn`, `fn*`, `#(…)`).
    pub(crate) fn is_closure(graph: &CodeGraph, id: NodeId) -> bool {
        graph.get_node(id).is_ok_and(|n| {
            n.node_type == NodeType::Function
                && ((n.properties.get_bool("is_synthetic") == Some(true)
                    && matches!(n.properties.get_string("execution_scope_kind"), Some("lambda" | "anonymous_method" | "closure")))
                    || n.properties.get_string("synthetic_kind") == Some("closure")
                    || Self::is_owned_callback(graph, id, n))
        })
    }

    /// a named function that is part of its owner's body — a
    /// TS/JS callback nobody calls by name, or a member of a Kotlin anonymous object declared in a function body. The
    /// one predicate of callers, callees, open sites and impact.
    pub(crate) fn is_owned_callback(graph: &CodeGraph, id: NodeId, node: &codegraph::Node) -> bool {
        (node.node_type == NodeType::Function && node.properties.get_bool("kotlin_object_member") == Some(true))
            || Self::is_uncalled_script_callback(graph, id, node)
    }

    /// a TypeScript/JavaScript function contained in another function that no resolved
    /// `Calls` edge enters (a callback passed as an argument or as an object-literal property value): part of its
    /// owner's body, not a call level. A nested function called by name stays a call level.
    /// the same predicate decides the closures of `analyze_impact`.
    pub(crate) fn is_uncalled_script_callback(graph: &CodeGraph, id: NodeId, node: &codegraph::Node) -> bool {
        if !matches!(node.properties.get_string("language"), Some("typescript" | "javascript")) {
            return false;
        }
        let edge_into = |from: NodeId, kind: EdgeType| {
            graph.get_edges_between(from, id).unwrap_or_default().iter().any(|e| graph.get_edge(*e).is_ok_and(|e| e.edge_type == kind))
        };
        let incoming = graph.get_neighbors(id, Direction::Incoming).unwrap_or_default();
        let nested = incoming.iter().any(|p| {
            graph.get_node(*p).is_ok_and(|n| n.node_type == NodeType::Function) && edge_into(*p, EdgeType::Contains)
        });
        nested && !incoming.iter().any(|p| edge_into(*p, EdgeType::Calls))
    }

    /// the closures contained in `id` (`Contains`, also through other closures).
    pub(crate) fn contained_closures(graph: &CodeGraph, id: NodeId) -> Vec<NodeId> {
        let mut found = Vec::new();
        let mut stack = vec![id];
        let mut seen = HashSet::from([id]);
        while let Some(current) = stack.pop() {
            let mut children: Vec<NodeId> = graph
                .get_neighbors(current, Direction::Outgoing)
                .unwrap_or_default()
                .into_iter()
                .filter(|c| {
                    !seen.contains(c)
                        && Self::is_closure(graph, *c)
                        && graph.get_edges_between(current, *c).unwrap_or_default().iter().any(|e| {
                            graph.get_edge(*e).is_ok_and(|e| e.edge_type == EdgeType::Contains)
                        })
                })
                .collect();
            children.sort_unstable();
            for child in children {
                seen.insert(child);
                found.push(child);
                stack.push(child);
            }
        }
        found.sort_unstable();
        found
    }

    /// queue the callees of the closures of `node` at `depth`, as callees of `node`.
    fn queue_closure_callees(
        graph: &CodeGraph,
        index: &HashMap<NodeId, Vec<NodeId>>,
        node: NodeId,
        depth: u32,
        visited: &HashSet<NodeId>,
        through: &mut HashSet<(NodeId, NodeId)>,
        queue: &mut VecDeque<(NodeId, NodeId, u32)>,
    ) {
        for closure in Self::contained_closures(graph, node) {
            for &callee in index.get(&closure).map(Vec::as_slice).unwrap_or_default() {
                if !visited.contains(&callee) && !Self::is_closure(graph, callee) && through.insert((callee, closure)) {
                    queue.push_back((callee, closure, depth));
                }
            }
        }
    }

    /// the nearest non-synthetic function containing
    /// a closure (`is_closure`); None for any other node.
    pub(crate) fn lambda_owner(graph: &CodeGraph, id: NodeId) -> Option<NodeId> {
        let synthetic = |id: NodeId| Self::is_closure(graph, id);
        if !synthetic(id) {
            return None;
        }
        let mut current = id;
        for _ in 0..64 {
            // the containing function, also when the file contains the closure too
            let parent = graph
                .get_neighbors(current, Direction::Incoming)
                .unwrap_or_default()
                .into_iter()
                .find(|p| {
                    graph.get_node(*p).is_ok_and(|n| n.node_type == NodeType::Function)
                        && graph.get_edges_between(*p, current).unwrap_or_default().iter().any(|e| {
                            graph.get_edge(*e).is_ok_and(|e| e.edge_type == EdgeType::Contains)
                        })
                })?;
            if !synthetic(parent) {
                return Some(parent);
            }
            current = parent;
        }
        None
    }

    /// the Calls edges of a caller/callee pair as call sites, with the grade Explore
    /// uses (`resolved_static` with resolver evidence 1, `legacy_unverified` otherwise), by line and edge.
    fn pair_call_sites(graph: &CodeGraph, caller: NodeId, callee: NodeId) -> Vec<serde_json::Value> {
        let unevaluated = graph.get_node(caller).ok().and_then(|n| n.properties.get_string_list_compat("cpp_unevaluated_sites")).unwrap_or_default();
        let mut sites: Vec<(i64, u64, serde_json::Value)> = graph
            .get_edges_between(caller, callee)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|id| graph.get_edge(id).ok().map(|edge| (id, edge)))
            .filter(|(_, edge)| edge.edge_type == EdgeType::Calls)
            .map(|(id, edge)| {
                let line = edge.properties.get_int("call_site_line").unwrap_or(0);
                let proven = edge.properties.get_int("resolver_evidence_version") == Some(1);
                let mut site = serde_json::json!({
                    "edgeId": id,
                    "line": (line > 0).then_some(line),
                    "column": edge.properties.get_int("call_site_column"),
                    "grade": if proven { "resolved_static" } else { "legacy_unverified" },
                    "resolver": edge.properties.get_string("resolver").or_else(|| edge.properties.get_string("resolved_by")),
                });
                // one of several targets of the site (build alternatives or dispatch over classes)
                if let Some(count) = edge.properties.get_int("call_site_alternatives") {
                    site["alternatives"] = count.into();
                    site["alternativeKind"] = edge.properties.get_string("alternative_kind").unwrap_or("").into();
                }
                // in `noexcept(…)`, `decltype(…)`, `requires`: checked by the compiler, never run
                if unevaluated.contains(&format!("{line}:{}", edge.properties.get_int("call_site_column").unwrap_or(-1))) {
                    site["unevaluated"] = true.into();
                }
                (line, id, site)
            })
            .collect();
        sites.sort_by_key(|(line, id, _)| (*line, *id));
        sites.into_iter().map(|(_, _, site)| site).collect()
    }

    /// Look up ops struct metadata from the Calls edge between two nodes.
    fn get_ops_struct_from_edge(
        graph: &CodeGraph,
        source: NodeId,
        target: NodeId,
    ) -> (Option<String>, Option<String>) {
        // Check both directions — for callers, edge is source→target.
        // For callees (same function reused), edge is target→source.
        for (s, t) in [(source, target), (target, source)] {
            if let Ok(edge_ids) = graph.get_edges_between(s, t) {
                for edge_id in edge_ids {
                    if let Ok(edge) = graph.get_edge(edge_id) {
                        if edge.edge_type == codegraph::EdgeType::Calls {
                            let st = edge
                                .properties
                                .get_string("struct_type")
                                .map(|s| s.to_string());
                            let field = edge
                                .properties
                                .get_string("field_name")
                                .map(|s| s.to_string());
                            if st.is_some() || field.is_some() {
                                return (st, field);
                            }
                        }
                    }
                }
            }
        }
        (None, None)
    }

    /// Find all functions that implement a given ops struct field.
    ///
    /// Scans all Calls edges for `struct_type` and `field_name` properties.
    /// If `struct_type` is provided, filters by struct. If `field_name` is
    /// provided, filters by field. Returns matching functions with their
    /// struct/field context.
    pub async fn find_implementors(
        &self,
        struct_type: Option<&str>,
        field_name: Option<&str>,
    ) -> Vec<ImplementorInfo> {
        let graph = self.graph.read().await;
        let mut results = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for (_, edge) in graph.iter_edges() {
            if edge.edge_type != codegraph::EdgeType::Calls {
                continue;
            }

            let edge_struct = edge.properties.get_string("struct_type");
            let edge_field = edge.properties.get_string("field_name");

            // Skip edges without ops struct metadata
            if edge_struct.is_none() {
                continue;
            }

            // Filter by struct_type if provided
            if let Some(st) = struct_type {
                if edge_struct.map(|s| s != st).unwrap_or(true) {
                    continue;
                }
            }

            // Filter by field_name if provided
            if let Some(fn_name) = field_name {
                if edge_field.map(|f| f != fn_name).unwrap_or(true) {
                    continue;
                }
            }

            // Get the target function (the implementor)
            let target_id = edge.target_id;
            if !seen.insert((
                target_id,
                edge_struct.map(|s| s.to_string()),
                edge_field.map(|f| f.to_string()),
            )) {
                continue;
            }

            if let Some(symbol) = self.node_to_symbol_info(&graph, target_id) {
                results.push(ImplementorInfo {
                    node_id: target_id,
                    symbol,
                    struct_type: edge_struct.map(|s| s.to_string()).unwrap_or_default(),
                    field_name: edge_field.map(|f| f.to_string()).unwrap_or_default(),
                });
            }
        }

        // Sort by struct_type, then field_name for consistent output
        results.sort_by(|a, b| {
            a.struct_type
                .cmp(&b.struct_type)
                .then(a.field_name.cmp(&b.field_name))
                .then(a.symbol.name.cmp(&b.symbol.name))
                .then_with(|| (&a.symbol.location.file, a.node_id).cmp(&(&b.symbol.location.file, b.node_id)))
        });

        results
    }

    fn detect_entry_type(&self, node: &codegraph::Node, name: &str) -> Option<EntryType> {
        let name_lower = name.to_lowercase();

        // Check for HTTP handlers
        if node.properties.get_string("route").is_some()
            || node.properties.get_string("http_method").is_some()
        {
            return Some(EntryType::HttpHandler);
        }

        // Check for main function
        if name == "main" || name == "__main__" {
            return Some(EntryType::Main);
        }

        // Check for test functions (by name, property, or file path)
        if name_lower.starts_with("test_")
            || name_lower.ends_with("_test")
            || name.starts_with("Test")
            || node.properties.get_bool("is_test").unwrap_or(false)
        {
            return Some(EntryType::TestEntry);
        }
        // Check if function lives in a test file (path-based detection)
        let path = node_props::path(node);
        if path.contains("/test/")
            || path.contains("/tests/")
            || path.contains("/__tests__/")
            || path.contains(".test.")
            || path.contains(".spec.")
            || path.contains("_test.")
        {
            return Some(EntryType::TestEntry);
        }

        // Check for CLI commands
        if name_lower.contains("command")
            || name_lower.contains("cli")
            || node.properties.get_bool("is_cli").unwrap_or(false)
        {
            return Some(EntryType::CliCommand);
        }

        // Check for event handlers
        if name_lower.starts_with("on_")
            || name_lower.starts_with("handle_")
            || name_lower.ends_with("_handler")
            || name_lower.ends_with("_callback")
        {
            return Some(EntryType::EventHandler);
        }

        // Check for public API (exported functions)
        if node_props::is_public(node) {
            return Some(EntryType::PublicApi);
        }

        None
    }

    /// Find duplicate/similar functions across the codebase.
    ///
    /// Compares all function embedding vectors pairwise and returns pairs
    /// above the similarity threshold. With Jina Code V2, a threshold of
    /// 0.70 reliably identifies clones while filtering noise.
    pub async fn find_duplicates(
        &self,
        threshold: f32,
        limit: usize,
        uri_filter: Option<&str>,
    ) -> DuplicateResult {
        let start = Instant::now();
        let symbol_vecs = self.symbol_vectors.read().await;
        let graph = self.graph.read().await;

        // Collect function vectors, optionally filtered by file
        let entries: Vec<(NodeId, &Vec<f32>)> = symbol_vecs
            .iter()
            .filter(|(node_id, _)| {
                let Ok(node) = graph.get_node(**node_id) else {
                    return false;
                };
                if node.node_type != NodeType::Function {
                    return false;
                }
                if let Some(filter) = uri_filter {
                    let path = node_props::path(node);
                    path.contains(filter)
                } else {
                    true
                }
            })
            .map(|(id, vec)| (*id, vec))
            .collect();

        let total_symbols = entries.len();
        let mut pairs: Vec<DuplicatePair> = Vec::new();

        // Pairwise comparison (O(n²) but n is typically <5000)
        for i in 0..entries.len() {
            for j in (i + 1)..entries.len() {
                let sim = cosine_similarity(entries[i].1, entries[j].1);
                if sim >= threshold {
                    let node_a = graph.get_node(entries[i].0);
                    let node_b = graph.get_node(entries[j].0);
                    if let (Ok(na), Ok(nb)) = (node_a, node_b) {
                        // Skip common trait impl names (default, new, from, etc.)
                        let name_a = node_props::name(na).to_lowercase();
                        let name_b = node_props::name(nb).to_lowercase();
                        if BOILERPLATE_NAMES.contains(&name_a.as_str())
                            && BOILERPLATE_NAMES.contains(&name_b.as_str())
                        {
                            continue;
                        }

                        // Skip pairs in the same file at similar lines (likely the same function)
                        let path_a = node_props::path(na);
                        let path_b = node_props::path(nb);
                        let line_a = node_props::line_start(na);
                        let line_b = node_props::line_start(nb);
                        if path_a == path_b && (line_a as i64 - line_b as i64).unsigned_abs() < 5 {
                            continue;
                        }

                        if let (Some(sym_a), Some(sym_b)) = (
                            self.node_to_symbol_info(&graph, entries[i].0),
                            self.node_to_symbol_info(&graph, entries[j].0),
                        ) {
                            // Canonicalise pair direction: symbol_a always
                            // has the lexicographically smaller name (ties
                            // broken by path + line). `entries` comes from
                            // a HashMap iterator with non-deterministic
                            // order, so without this, (a,b) and (b,a)
                            // appearances flip between runs and break
                            // regression tests.
                            let (sa, sb, ida, idb) = if (
                                sym_a.name.as_str(),
                                sym_a.location.file.as_str(),
                                sym_a.location.line,
                            ) <= (
                                sym_b.name.as_str(),
                                sym_b.location.file.as_str(),
                                sym_b.location.line,
                            ) {
                                (sym_a, sym_b, entries[i].0, entries[j].0)
                            } else {
                                (sym_b, sym_a, entries[j].0, entries[i].0)
                            };
                            pairs.push(DuplicatePair {
                                symbol_a: sa,
                                node_id_a: ida,
                                symbol_b: sb,
                                node_id_b: idb,
                                similarity: sim,
                            });
                        }
                    }
                }
            }
        }

        // Sort by similarity descending
        pairs.sort_by(|a, b| {
            b.similarity
                .partial_cmp(&a.similarity)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        pairs.truncate(limit);

        DuplicateResult {
            pairs,
            total_symbols_compared: total_symbols,
            threshold,
            query_time_ms: start.elapsed().as_millis() as u64,
        }
    }

    /// Find functions most similar to a given function.
    ///
    /// Returns the top N functions closest to the target in embedding space.
    /// Useful for "is there already a function that does this?" checks.
    pub async fn find_similar(&self, target_node_id: NodeId, limit: usize) -> DuplicateResult {
        let start = Instant::now();
        let symbol_vecs = self.symbol_vectors.read().await;
        let graph = self.graph.read().await;

        let target_vec = match symbol_vecs.get(&target_node_id) {
            Some(v) => v.clone(),
            None => {
                return DuplicateResult {
                    pairs: Vec::new(),
                    total_symbols_compared: 0,
                    threshold: 0.0,
                    query_time_ms: start.elapsed().as_millis() as u64,
                };
            }
        };

        let target_node = graph.get_node(target_node_id).ok();

        let mut scored: Vec<(NodeId, f32)> = symbol_vecs
            .iter()
            .filter(|(id, _)| **id != target_node_id)
            .filter(|(id, _)| {
                graph
                    .get_node(**id)
                    .map(|n| n.node_type == NodeType::Function)
                    .unwrap_or(false)
            })
            .map(|(id, vec)| (*id, cosine_similarity(&target_vec, vec)))
            .filter(|(_, sim)| *sim > 0.1)
            .collect();

        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(limit);

        let pairs: Vec<DuplicatePair> = scored
            .into_iter()
            .filter_map(|(node_id, sim)| {
                // Verify both nodes still exist
                graph.get_node(node_id).ok()?;
                target_node?;
                let sym_a = self.node_to_symbol_info(&graph, target_node_id)?;
                let sym_b = self.node_to_symbol_info(&graph, node_id)?;
                Some(DuplicatePair {
                    symbol_a: sym_a,
                    node_id_a: target_node_id,
                    symbol_b: sym_b,
                    node_id_b: node_id,
                    similarity: sim,
                })
            })
            .collect();

        let total = symbol_vecs.len();
        DuplicateResult {
            pairs,
            total_symbols_compared: total,
            threshold: 0.0,
            query_time_ms: start.elapsed().as_millis() as u64,
        }
    }

    /// Cluster functions into semantic groups using greedy clustering.
    ///
    /// Picks an unassigned function, finds all functions within `threshold`
    /// similarity, forms a cluster, repeats. Labels clusters by the most
    /// central member's name.
    pub async fn cluster_symbols(
        &self,
        threshold: f32,
        min_cluster_size: usize,
        limit: usize,
    ) -> ClusterResult {
        let start = Instant::now();
        let symbol_vecs = self.symbol_vectors.read().await;
        let graph = self.graph.read().await;

        // Collect function vectors, excluding boilerplate names
        let entries: Vec<(NodeId, &Vec<f32>)> = symbol_vecs
            .iter()
            .filter(|(node_id, _)| {
                let Ok(node) = graph.get_node(**node_id) else {
                    return false;
                };
                if node.node_type != NodeType::Function {
                    return false;
                }
                let name = node_props::name(node).to_lowercase();
                !BOILERPLATE_NAMES.contains(&name.as_str())
            })
            .map(|(id, vec)| (*id, vec))
            .collect();

        let total_symbols = entries.len();
        let mut assigned = vec![false; entries.len()];
        let mut clusters: Vec<SymbolCluster> = Vec::new();

        for i in 0..entries.len() {
            if assigned[i] {
                continue;
            }

            // Find all unassigned entries similar to entries[i]
            let mut members = vec![i];
            for j in (i + 1)..entries.len() {
                if assigned[j] {
                    continue;
                }
                let sim = cosine_similarity(entries[i].1, entries[j].1);
                if sim >= threshold {
                    members.push(j);
                }
            }

            if members.len() < min_cluster_size {
                continue;
            }

            // Mark as assigned
            for &idx in &members {
                assigned[idx] = true;
            }

            // Build cluster
            let cluster_members: Vec<ClusterMember> = members
                .iter()
                .filter_map(|&idx| {
                    let node = graph.get_node(entries[idx].0).ok()?;
                    let sim = cosine_similarity(entries[i].1, entries[idx].1);
                    Some(ClusterMember {
                        node_id: entries[idx].0,
                        name: node_props::name(node).to_string(),
                        file: node_props::path(node).to_string(),
                        line: node_props::line_start(node),
                        similarity_to_centroid: sim,
                    })
                })
                .collect();

            let label = cluster_members
                .first()
                .map(|m| m.name.clone())
                .unwrap_or_else(|| "unknown".to_string());

            let size = cluster_members.len();
            clusters.push(SymbolCluster {
                label,
                members: cluster_members,
                size,
            });
        }

        // Sort by size descending
        clusters.sort_by(|a, b| b.size.cmp(&a.size));
        clusters.truncate(limit);

        let unclustered = assigned.iter().filter(|&&a| !a).count();

        ClusterResult {
            clusters,
            total_symbols,
            unclustered,
            query_time_ms: start.elapsed().as_millis() as u64,
        }
    }

    /// Compare two functions structurally and semantically.
    pub async fn compare_symbols(
        &self,
        node_id_a: NodeId,
        node_id_b: NodeId,
    ) -> Option<SymbolComparison> {
        let symbol_vecs = self.symbol_vectors.read().await;
        let graph = self.graph.read().await;

        let node_a = graph.get_node(node_id_a).ok()?;
        let node_b = graph.get_node(node_id_b).ok()?;

        let sym_a = self.node_to_symbol_info(&graph, node_id_a)?;
        let sym_b = self.node_to_symbol_info(&graph, node_id_b)?;

        // Semantic similarity
        let similarity = match (symbol_vecs.get(&node_id_a), symbol_vecs.get(&node_id_b)) {
            (Some(va), Some(vb)) => cosine_similarity(va, vb),
            _ => 0.0,
        };

        // Structural comparison
        let path_a = node_props::path(node_a);
        let path_b = node_props::path(node_b);
        let lang_a = path_a.rsplit('.').next().unwrap_or("");
        let lang_b = path_b.rsplit('.').next().unwrap_or("");

        let complexity_a = node_a
            .properties
            .get_int("complexity_cyclomatic")
            .unwrap_or(0) as u32;
        let complexity_b = node_b
            .properties
            .get_int("complexity_cyclomatic")
            .unwrap_or(0) as u32;

        let structural = StructuralComparison {
            same_file: path_a == path_b,
            same_language: lang_a == lang_b,
            complexity_a,
            complexity_b,
            lines_a: node_props::line_end(node_a).saturating_sub(node_props::line_start(node_a))
                + 1,
            lines_b: node_props::line_end(node_b).saturating_sub(node_props::line_start(node_b))
                + 1,
            param_count_a: node_a
                .properties
                .get_string_list_compat("parameters")
                .map(|p| p.len())
                .unwrap_or(0),
            param_count_b: node_b
                .properties
                .get_string_list_compat("parameters")
                .map(|p| p.len())
                .unwrap_or(0),
        };

        // Find shared callers/callees by scanning all edges
        let mut callers_a = std::collections::HashSet::new();
        let mut callers_b = std::collections::HashSet::new();
        let mut callees_a = std::collections::HashSet::new();
        let mut callees_b = std::collections::HashSet::new();

        for (_eid, edge) in graph.iter_edges() {
            if edge.edge_type != EdgeType::Calls {
                continue;
            }
            if let Ok(src) = graph.get_node(edge.source_id) {
                let src_name = node_props::name(src).to_string();
                if edge.target_id == node_id_a {
                    callers_a.insert(src_name.clone());
                }
                if edge.target_id == node_id_b {
                    callers_b.insert(src_name);
                }
            }
            if let Ok(tgt) = graph.get_node(edge.target_id) {
                let tgt_name = node_props::name(tgt).to_string();
                if edge.source_id == node_id_a {
                    callees_a.insert(tgt_name.clone());
                }
                if edge.source_id == node_id_b {
                    callees_b.insert(tgt_name);
                }
            }
        }

        let mut shared_callers: Vec<String> = callers_a.intersection(&callers_b).cloned().collect();
        let mut shared_callees: Vec<String> = callees_a.intersection(&callees_b).cloned().collect();
        shared_callers.sort_unstable();
        shared_callees.sort_unstable();

        // Generate verdict
        let verdict = if similarity > 0.9 {
            "Near-identical: likely copy-paste clone. Consider extracting shared function."
                .to_string()
        } else if similarity > 0.7 {
            "Highly similar: same algorithm with different details. Review for consolidation."
                .to_string()
        } else if similarity > 0.5 {
            "Moderately similar: related functionality but distinct implementations.".to_string()
        } else if similarity > 0.3 {
            "Loosely related: some conceptual overlap but different purposes.".to_string()
        } else {
            "Unrelated: different functionality despite any naming similarity.".to_string()
        };

        Some(SymbolComparison {
            symbol_a: sym_a,
            symbol_b: sym_b,
            similarity,
            verdict,
            structural,
            shared_callers,
            shared_callees,
        })
    }
}

/// Common boilerplate function names across all supported languages.
/// These produce false positive duplicates/clusters because they share identical
/// signatures despite being unrelated implementations.
const BOILERPLATE_NAMES: &[&str] = &[
    // Rust traits
    "default",
    "new",
    "from",
    "fmt",
    "clone",
    "drop",
    "deref",
    "eq",
    "hash",
    "into",
    "try_from",
    "try_into",
    "serialize",
    "deserialize",
    // Java/Kotlin/C#
    "tostring",
    "hashcode",
    "equals",
    "compareto",
    "getclass",
    "finalize",
    "dispose",
    "close",
    "gettype",
    "gethashcode",
    // Python
    "__init__",
    "__str__",
    "__repr__",
    "__eq__",
    "__hash__",
    "__len__",
    "__iter__",
    "__next__",
    "__enter__",
    "__exit__",
    "__del__",
    // JavaScript/TypeScript
    "constructor",
    "tostring",
    "valueof",
    "tolocalestring",
    "tojson",
    // C/C++
    "main",
    "init",
    "destroy",
    "free",
    "malloc",
    "realloc",
    // Go
    "string",
    "error",
    "len",
    "close",
    // PHP
    "__construct",
    "__destruct",
    "__tostring",
    "__clone",
    "__get",
    "__set",
    // Ruby
    "initialize",
    "to_s",
    "to_str",
    "inspect",
    "hash",
    "eql?",
    // Swift
    "init",
    "deinit",
    "description",
    // Common getters/setters (all languages)
    "get",
    "set",
    "getvalue",
    "setvalue",
];

/// Cosine similarity between two vectors. Returns 0.0 for zero-length vectors.
fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    Probe::new(a).cosine(b)
}


/// The index model served by an embedding engine, from its model name: the display names of
/// the in-process models, the alias of the embedding service.
pub(crate) fn served_model(engine_model: &str) -> Option<&'static str> {
    match engine_model {
        "Jina Code V2 (768d, 8K context)" => Some("jina-code-v2"),
        "BGE-Small-EN-v1.5 (384d, 512-tok context)" => Some("bge-small"),
        "Granite-Embedding-97M-Multilingual-R2 (384d, 32K context)" => Some("granite-97m"),
        "embeddings_small" => Some("embeddings_small"),
        _ => None,
    }
}


// Only a generation-private writer may expose partial blocks. The reader
// stays on the last sealed generation until the builder promotes the next.
fn isolated_builder() -> bool {
    std::env::var("CODEGRAPH_MANAGED_INDEX").as_deref() == Ok("true")
        && std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("false")
        && ["CODEGRAPH_OPERATION_FILE", "CODEGRAPH_STORAGE_ROOT", "CODEGRAPH_EMBEDDING_CACHE_DB"]
            .iter().all(|key| std::env::var_os(key).is_some_and(|s| !s.is_empty()))
}

fn persist_blocks(
    db: &mut dyn codegraph::StorageBackend,
    payloads: impl Iterator<Item=codegraph::storage::BatchOperation>,
    metadata: Vec<codegraph::storage::BatchOperation>,
    limit: usize,
    mut check: impl FnMut() -> Result<(), String>,
) -> Result<(), String> {
    let mut payloads = payloads.peekable();
    db.put(b"embedding_status", b"partial:0").map_err(|e| e.to_string())?;
    db.flush().map_err(|e| e.to_string())?;
    while payloads.peek().is_some() {
        check()?;
        db.write_stream(&mut payloads.by_ref().take(limit.max(1))).map_err(|e| e.to_string())?;
    }
    check()?;
    db.write_batch(metadata).map_err(|e| e.to_string())
}

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Splits tool execution into submodules and adds index
//   operations, an immutable reader mode with semantic readiness, bounded evidence sites and workspace index locking.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! MCP Server Implementation
//!
//! Handles MCP protocol requests and routes them to CodeGraph functionality.

// Telemetry emission is shared with the daemon and other modes; see
// `crate::telemetry`. The `TEL:` stderr protocol is forwarded to PostHog by the
// npm wrapper — no network calls happen in the Rust binary.
use crate::telemetry::emit_tel;

/// Map a raw tool-error string to a coarse, allowlisted class. The raw
/// message MUST NOT be emitted — it routinely contains file paths and
/// usernames (e.g. "No symbols found in 'file:///Users/<name>/...'").
/// Mirrors the extension's `categorizeError` so both channels align.
fn classify_tool_error(e: &str) -> &'static str {
    let m = e.to_ascii_lowercase();
    if m.contains("not initialized") || m.contains("not running") || m.contains("unavailable") {
        "server_unavailable"
    } else if m.contains("not indexed") || m.contains("no index") || m.contains("index is empty") {
        "not_indexed"
    } else if m.contains("no symbols found")
        || m.contains("not found")
        || m.contains("no such")
        || m.contains("no results")
        || m.contains("does not exist")
    {
        "not_found"
    } else if m.contains("invalid uri")
        || m.contains("invalid file path")
        || m.contains("invalid param")
        || m.contains("missing required")
        || m.contains("invalid argument")
    {
        "invalid_params"
    } else if m.contains("timeout") || m.contains("timed out") {
        "timeout"
    } else if m.contains("parse") {
        "parse_error"
    } else if m.contains("panic") || m.contains("internal error") {
        "internal_error"
    } else {
        "other"
    }
}

/// Guard the tool name before logging: only pass through our own fixed
/// `codegraph_*` identifiers, so a malformed `tools/call` can't smuggle an
/// arbitrary string (potential PII) into telemetry.
fn safe_tool_name(name: &str) -> &str {
    if name.len() <= 64
        && name.starts_with("codegraph_")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        name
    } else {
        "other"
    }
}

/// Serialize a tool result for the MCP text channel. Defaults to COMPACT JSON
/// (no pretty-print indentation) — the consumer is an LLM agent that parses
/// JSON identically either way, while pretty-printing is ~25-40% pure
/// whitespace on codegraph's nested results. At ~3k installs with
/// `symbol_search` alone returning thousands of multi-KB results per day, this
/// is a lossless, zero-schema, fleet-wide token cut.
///
/// Set `CODEGRAPH_MCP_PRETTY=1` to restore the indented form for human
/// inspection. This is phase 1 of MCP output compaction; per-tool structural
/// compaction (columnar rows, path legends, default caps) layers on top later,
/// each validated against the `resultSizeBucket` telemetry.
fn serialize_tool_result(result: &Value) -> String {
    serialize_tool_result_mode(result, std::env::var_os("CODEGRAPH_MCP_PRETTY").is_some())
}

fn serialize_tool_result_mode(result: &Value, pretty: bool) -> String {
    if pretty {
        serde_json::to_string_pretty(result).unwrap_or_else(|_| result.to_string())
    } else {
        serde_json::to_string(result).unwrap_or_else(|_| result.to_string())
    }
}

use super::protocol::*;
use super::resources::get_all_resources;
use super::tools::{get_all_tools, tool_in_profile, ToolProfile};
use super::transport::AsyncStdioTransport;
use crate::ai_query::QueryEngine;
use crate::domain::node_props;
use crate::index_operation::{try_publish_lock, IndexOperationJournal, OperationSnapshot};
use crate::index_state::IndexState;
use crate::indexer::{IndexConfig, Indexer};
use crate::memory::{self, MemoryManager};
use crate::parser_registry::ParserRegistry;
use codegraph::{CodeGraph, NamespacedBackend, RocksDBBackend, StorageBackend};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

// the tool implementations, by subject
#[path = "execute_search.rs"]
mod execute_search;
#[path = "execute_graph.rs"]
mod execute_graph;
#[path = "execute_context.rs"]
mod execute_context;
#[path = "execute_memory.rs"]
mod execute_memory;
#[path = "execute_docs.rs"]
mod execute_docs;
#[path = "execute_admin.rs"]
mod execute_admin;

const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "codegraph";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// MCP Backend - wraps CodeGraph components for MCP access
#[derive(Clone)]
pub struct McpBackend {
    pub graph: Arc<RwLock<CodeGraph>>,
    pub parsers: Arc<ParserRegistry>,
    pub query_engine: Arc<QueryEngine>,
    pub memory_manager: Arc<MemoryManager>,
    pub workspace_folders: Vec<PathBuf>,
    /// Project slug used as namespace in the shared graph database
    pub project_slug: String,
    /// Additional directories to exclude from indexing
    pub exclude_dirs: Vec<String>,
    /// Maximum number of files to index
    pub max_files: usize,
    /// Shared indexer for directory walking and file parsing
    pub indexer: Arc<Indexer>,
    /// Index state for hash persistence (shared with indexer)
    index_state: Arc<Mutex<IndexState>>,
    /// Skip embedding generation — graph + structural tools only.
    /// For CI / one-shot runs where semantic search isn't needed.
    /// Avoids loading the ~100MB ONNX model entirely.
    pub graph_only: bool,
    /// semantic state of the served generation (query reader only).
    pub semantic_state: super::reader_semantic::SharedSemanticState,
}

/// Outcome of the startup poison-detection pass, persisted as
/// `~/.codegraph/last-recovery.<pid>.json` for the extension to report as
/// `server.recovery`. Numbers/bools/enums only — no paths, no free text.
struct RecoveryStats {
    sentinels_found: usize,
    sentinels_alive: usize,
    sentinels_dead: usize,
    legacy_sentinel: bool,
    /// "none" | "ok" | "err"
    bump: &'static str,
    generation: u64,
    swept_ok: usize,
    swept_fail: usize,
}

impl Default for RecoveryStats {
    fn default() -> Self {
        Self {
            sentinels_found: 0,
            sentinels_alive: 0,
            sentinels_dead: 0,
            legacy_sentinel: false,
            bump: "none",
            generation: 0,
            swept_ok: 0,
            swept_fail: 0,
        }
    }
}

impl McpBackend {
    /// One attempt: identify the embedding service (blocking
    /// HTTP, off the async workers) and load the generation's vectors.
    async fn reader_semantic_attempt(&self) -> super::reader_semantic::Attempt {
        use super::reader_semantic::{error_code, Attempt};
        for folder in &self.workspace_folders {
            let manager = self.memory_manager.clone();
            let folder = folder.clone();
            let handle = tokio::runtime::Handle::current();
            match tokio::task::spawn_blocking(move || handle.block_on(manager.initialize(&folder))).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return Attempt::Unavailable { detail: error_code(&error.to_string()) },
                Err(_) => return Attempt::Unavailable { detail: "EMBEDDING_INIT_ABORTED".to_owned() },
            }
        }
        let Some(engine) = self.memory_manager.get_vector_engine().await else {
            return Attempt::Unavailable { detail: super::reader_semantic::EMBEDDING_UNAVAILABLE.to_owned() };
        };
        self.query_engine.set_vector_engine(engine).await;
        let loaded = self.query_engine.load_symbol_vectors(&self.project_slug).await;
        if let Some((expected, persisted)) = self.query_engine.last_profile_mismatch() {
            self.query_engine.clear_vector_engine().await;
            self.memory_manager.clear_engine().await;
            return Attempt::ProfileMismatch { expected, persisted };
        }
        if self.query_engine.semantic_snapshot_ready() {
            Attempt::Ready { vectors: loaded }
        } else {
            Attempt::CountMismatch { expected: QueryEngine::check_embedding_status(&self.project_slug).1, loaded }
        }
    }

    /// Create a new MCP backend for the given workspace.
    ///
    /// Starts with a fresh in-memory graph (re-indexes all files on startup).
    /// After indexing, persists to the shared database at `~/.codegraph/graph.db`
    /// (namespaced by project slug) for cross-project access.
    pub fn new(
        workspaces: Vec<PathBuf>,
        exclude_dirs: Vec<String>,
        max_files: usize,
        embedding_model: codegraph_memory::EmbeddingBackend,
        full_body_embedding: bool,
    ) -> Self {
        let primary = workspaces.first().expect("At least one workspace required");
        let _startup_guard = if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") {
            None
        } else { Some(crate::index_operation::publish_lock(primary).unwrap_or_else(|code| panic!("{code}"))) };
        let slug = memory::project_slug(primary);
        tracing::info!("Project slug: {}", slug);
        tracing::info!(
            "Workspace folders: {:?} ({} total)",
            workspaces,
            workspaces.len()
        );

        // Try to load persisted graph from previous session.
        //
        // Three outcomes are kept distinct on purpose — collapsing them into
        // a single fallback (the prior `_ =>` arm) hid stale-LOCK failures
        // as "no prior data" and silently downgraded the session to
        // memory-only mode (see issue #3 follow-up).
        let graph = match Self::open_persistent_graph(&slug) {
            Ok(g) if g.node_count() > 0 => {
                tracing::info!(
                    "Loaded persisted graph ({} nodes) from previous session",
                    g.node_count()
                );
                Arc::new(RwLock::new(g))
            }
            Ok(_) => {
                tracing::info!("No persisted graph found — starting fresh");
                Arc::new(RwLock::new(
                    CodeGraph::in_memory().expect("Failed to create in-memory graph"),
                ))
            }
            Err(e) => {
                if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true")
                    && memory::shared_graph_db_path().is_ok_and(|path| path.exists()) { panic!("INDEX_NOT_READY"); }
                tracing::error!(
                    "RocksDB graph.db open failed: {e} — running in-memory only this session. \
                     Changes will NOT persist across restarts. Inspect ~/.codegraph/graph.db and \
                     ensure no other codegraph-server process is running."
                );
                Arc::new(RwLock::new(
                    CodeGraph::in_memory().expect("Failed to create in-memory graph"),
                ))
            }
        };

        // Resolve extension path from binary location for model discovery
        // In dev: target/debug/codegraph-server -> project root (go up 3 levels)
        // In prod: extension/bin/codegraph-server -> extension root (go up 2 levels)
        let extension_path = std::env::current_exe().ok().and_then(|exe| {
            let exe_dir = exe.parent()?;
            // Check if we're in target/debug or target/release
            if exe_dir.ends_with("debug") || exe_dir.ends_with("release") {
                // Dev environment: go up to project root (target -> project)
                exe_dir.parent()?.parent().map(|p| p.to_path_buf())
            } else {
                // Prod environment: assume bin/ -> extension root
                exe_dir.parent().map(|p| p.to_path_buf())
            }
        });

        tracing::info!("Extension path for models: {:?}", extension_path);

        let query_engine = QueryEngine::new(Arc::clone(&graph));
        query_engine.set_full_body_embedding(full_body_embedding);

        let parsers = Arc::new(ParserRegistry::new());
        let index_state = Arc::new(Mutex::new(IndexState::for_workspace(&slug, primary)));
        let indexer = Arc::new(Indexer::new(Arc::clone(&parsers), Arc::clone(&index_state)));

        Self {
            query_engine: Arc::new(query_engine),
            graph,
            parsers,
            memory_manager: Arc::new(MemoryManager::with_model(extension_path, embedding_model)),
            workspace_folders: workspaces,
            project_slug: slug,
            exclude_dirs,
            max_files,
            indexer,
            index_state,
            graph_only: false,
            semantic_state: Default::default(),
        }
    }

    /// Open the shared graph database with project-scoped namespacing.
    ///
    /// Opens RocksDB at `~/.codegraph/graph.db`, wraps with NamespacedBackend,
    /// loads all data into in-memory caches, then detaches storage to release
    /// the database lock. Used for cross-project graph access (T1-4).
    pub fn open_persistent_graph(slug: &str) -> Result<CodeGraph, String> {
        if std::env::var("CODEGRAPH_QUERY_CATALOG").as_deref() == Ok("true") {
            return CodeGraph::in_memory().map_err(|_| "INDEX_NOT_READY".to_owned());
        }
        let mut db_path = memory::shared_graph_db_path().map_err(|e| format!("{e}"))?;
        if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") {
            let rocks = RocksDBBackend::open_read_only(&db_path).map_err(|_| "INDEX_NOT_READY")?;
            let graph = CodeGraph::with_backend(Box::new(NamespacedBackend::new(Box::new(rocks), slug)))
                .map_err(|_| "INDEX_NOT_READY")?;
            return Ok(graph);
        }

        // Ensure parent directory exists
        if let Some(parent) = db_path.parent().map(std::path::Path::to_path_buf) {
            std::fs::create_dir_all(&parent)
                .map_err(|e| format!("Failed to create ~/.codegraph: {e}"))?;

            // Poison recovery, take 2. A corrupt graph DB (torn SST/MANIFEST
            // from a hard kill mid-persist) makes RocksDB's C++ open/scan
            // deref a bad block → native 0xC0000005 that no Result/
            // catch_unwind can catch, so detection has to span restarts.
            //
            // 0.18.3 used a single sentinel + rename-quarantine. Telemetry
            // showed 26/28 machines still looping: on Windows the rename/
            // remove of the DB directory loses to lingering handles (the
            // just-crashed process, AV scanners, sibling sessions reopening
            // the shared DB), and a single sentinel misreads a healthy
            // concurrent load as a crashed one.
            //
            // Now: per-PID sentinels (`graph.loading.<pid>`) judged by a
            // liveness probe — only a DEAD owner's sentinel is poison — and
            // recovery REDIRECTS instead of renaming: bump the generation
            // pointer so every call site resolves a fresh `graph.db.N`.
            // Redirecting always succeeds; removing the poisoned directory
            // becomes best-effort cleanup that retries on later startups via
            // the sweep below.
            let mut stats = RecoveryStats::default();
            let (dead, alive, legacy) = Self::classify_load_sentinels(&parent);
            stats.sentinels_found = dead.len() + alive;
            stats.sentinels_alive = alive;
            stats.sentinels_dead = dead.len();
            stats.legacy_sentinel = legacy;

            if !dead.is_empty() {
                match memory::bump_graph_generation() {
                    Ok(fresh) => {
                        tracing::warn!(
                            "dead graph-load sentinel found — prior load crashed on a poisoned DB; \
                             redirected to {}",
                            fresh.display()
                        );
                        stats.bump = "ok";
                        db_path = fresh;
                    }
                    Err(e) => {
                        tracing::warn!("failed to bump graph generation: {e}");
                        stats.bump = "err";
                    }
                }
                for path in &dead {
                    let _ = std::fs::remove_file(path);
                }
            }

            // Best-effort sweep of older-generation / poisoned DB dirs. Runs
            // every startup so directories whose handles were held at
            // redirect time still get cleaned up eventually. No-op when only
            // the current DB exists.
            let (swept_ok, swept_fail) = Self::sweep_stale_graph_dbs(&parent, &db_path);
            stats.swept_ok = swept_ok;
            stats.swept_fail = swept_fail;
            stats.generation = memory::graph_db_generation();

            // Persist the recovery breadcrumb whenever there was anything to
            // decide — the extension reports it as `server.recovery`. Three
            // releases of recovery logic ran blind on the looper cohort; this
            // is the instrument that ends the guessing.
            if stats.sentinels_found > 0 || stats.legacy_sentinel || stats.swept_fail > 0 {
                Self::write_recovery_breadcrumb(&parent, &stats);
            }
        }

        // Mark WHERE we are (telemetry) and arm this process's sentinel for
        // the load. The phase guard resets to `serving` on return; the
        // sentinel only clears on a completed load (success or graceful
        // error), not on a native AV. The sentinel body carries this
        // process's start time so a recycled PID can't impersonate a live
        // loader (Windows reuses PIDs aggressively during crash-restart
        // churn).
        let _phase = crate::crash_phase::enter("graph_load");
        let sentinel = db_path
            .parent()
            .map(|p| p.join(format!("graph.loading.{}", std::process::id())));
        if let Some(s) = &sentinel {
            let body = Self::own_start_time()
                .map(|t| t.to_string())
                .unwrap_or_default();
            let _ = std::fs::write(s, body);
        }

        let result = Self::load_persistent_graph_inner(&db_path, slug);
        if let Some(s) = &sentinel {
            let _ = std::fs::remove_file(s);
        }

        match result {
            Ok(graph) => Ok(graph),
            Err(e) => {
                // RocksDB reported corruption gracefully (didn't AV).
                // Redirect to a fresh generation and retry once so the
                // session still gets a usable, persistable graph rather than
                // running in-memory-only.
                tracing::warn!("graph DB load failed ({e}); redirecting to a fresh generation");
                let fresh = memory::bump_graph_generation().map_err(|e| format!("{e}"))?;
                if let Some(parent) = fresh.parent() {
                    Self::sweep_stale_graph_dbs(parent, &fresh);
                }
                Self::load_persistent_graph_inner(&fresh, slug)
            }
        }
    }

    /// Classify load sentinels in `dir` → (dead sentinel paths, live count,
    /// legacy present).
    ///
    /// A sentinel is DEAD (= poison evidence) when any of:
    /// - its owner PID no longer exists;
    /// - the PID exists but with a different process start time — a recycled
    ///   PID (Windows reuses them aggressively during crash-restart churn;
    ///   on 0.18.4 this masked dead loaders as "alive" indefinitely);
    /// - the file is older than [`Self::SENTINEL_STALE_SECS`] (a real load
    ///   takes seconds — was 600s on 0.18.4, long enough for a crash-restart
    ///   burst to die down before detection could fire);
    /// - it is the legacy bare `graph.loading` file (only 0.18.3 wrote it,
    ///   and only a crashed 0.18.3 load leaves it behind).
    fn classify_load_sentinels(dir: &std::path::Path) -> (Vec<std::path::PathBuf>, usize, bool) {
        let mut dead = Vec::new();
        let mut alive = 0usize;
        let mut legacy = false;

        let Ok(entries) = std::fs::read_dir(dir) else {
            return (dead, alive, legacy);
        };
        for e in entries.flatten() {
            let path = e.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name == "graph.loading" {
                // 0.18.3's single sentinel — its presence means a 0.18.3 load
                // crashed and nothing has recovered since.
                legacy = true;
                dead.push(path);
                continue;
            }
            let Some(pid) = name
                .strip_prefix("graph.loading.")
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == std::process::id() {
                continue; // our own (shouldn't exist yet, but never self-trigger)
            }
            let stale = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age.as_secs() > Self::SENTINEL_STALE_SECS);
            let recorded_start = std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok());
            if stale || !Self::pid_is_alive_with_start(pid, recorded_start) {
                dead.push(path);
            } else {
                alive += 1; // healthy concurrent load — not poison
            }
        }
        (dead, alive, legacy)
    }

    /// A real load takes seconds; anything older than this is dead no matter
    /// what the PID looks like.
    const SENTINEL_STALE_SECS: u64 = 90;

    /// Liveness probe for a sentinel owner. When the sentinel recorded the
    /// owner's process start time, the live process must match it — a PID
    /// that exists with a DIFFERENT start time is a recycled PID, i.e. the
    /// real owner is dead.
    fn pid_is_alive_with_start(pid: u32, recorded_start: Option<u64>) -> bool {
        use sysinfo::{Pid, System};
        let mut sys = System::new();
        let p = Pid::from_u32(pid);
        sys.refresh_process(p);
        match (sys.process(p), recorded_start) {
            (None, _) => false,
            (Some(proc_), Some(start)) => proc_.start_time() == start,
            (Some(_), None) => true, // old-format sentinel — PID existence is all we have
        }
    }

    /// This process's start time (same clock sysinfo reports for liveness).
    fn own_start_time() -> Option<u64> {
        use sysinfo::{Pid, System};
        let mut sys = System::new();
        let p = Pid::from_u32(std::process::id());
        sys.refresh_process(p);
        sys.process(p).map(|proc_| proc_.start_time())
    }

    /// Persist the recovery decision as a breadcrumb the extension reports as
    /// `server.recovery`. Every field is a number/bool/enum — no paths, no
    /// free text. Best-effort, never panics.
    fn write_recovery_breadcrumb(dir: &std::path::Path, stats: &RecoveryStats) {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let pid = std::process::id();
        let json = format!(
            "{{\"schema\":1,\"ts\":{ts},\"pid\":{pid},\"found\":{},\"alive\":{},\"dead\":{},\
             \"legacy\":{},\"bump\":\"{}\",\"generation\":{},\"sweptOk\":{},\"sweptFail\":{}}}",
            stats.sentinels_found,
            stats.sentinels_alive,
            stats.sentinels_dead,
            stats.legacy_sentinel,
            stats.bump,
            stats.generation,
            stats.swept_ok,
            stats.swept_fail,
        );
        let _ = std::fs::write(dir.join(format!("last-recovery.{pid}.json")), json);
    }

    /// Best-effort cleanup of graph DB directories that are not the current
    /// generation (`graph.db` / `graph.db.<n>` left behind by a redirect).
    /// Failures are expected while handles linger — a later startup retries.
    /// Returns (cleaned, failed) counts for the recovery breadcrumb.
    fn sweep_stale_graph_dbs(dir: &std::path::Path, current: &std::path::Path) -> (usize, usize) {
        let mut ok = 0usize;
        let mut fail = 0usize;
        let Ok(entries) = std::fs::read_dir(dir) else {
            return (ok, fail);
        };
        for e in entries.flatten() {
            let path = e.path();
            if path == *current || !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let is_db_dir = name == "graph.db"
                || name.strip_prefix("graph.db.").is_some_and(|suffix| {
                    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
                });
            if is_db_dir {
                if Self::quarantine_graph_db(&path) {
                    ok += 1;
                } else {
                    fail += 1;
                }
            }
        }
        (ok, fail)
    }

    /// Open RocksDB at `db_path`, load the `slug` namespace into memory, and
    /// detach storage to release the lock. The fallible core of
    /// [`open_persistent_graph`], split out so the poison-pill wrapper can
    /// retry it on a fresh DB after quarantining a corrupt one.
    fn load_persistent_graph_inner(
        db_path: &std::path::Path,
        slug: &str,
    ) -> Result<CodeGraph, String> {
        // Stale-LOCK recovery: a prior crash can leave LOCK in place. The
        // recovery variant only clobbers it after probing for a live holder —
        // a healthy concurrent process is still respected.
        let rocks = crate::shared_store::writer(db_path)
            .map_err(|e| format!("Failed to open graph.db: {e}"))?;
        let namespaced = NamespacedBackend::new(Box::new(rocks), slug);
        let mut graph = CodeGraph::with_backend(Box::new(namespaced))
            .map_err(|e| format!("Failed to load graph: {e}"))?;

        // Detach to release the RocksDB lock — all data is now in memory
        graph
            .detach_storage()
            .map_err(|e| format!("Failed to detach storage: {e}"))?;

        Ok(graph)
    }

    /// Move a corrupt `graph.db` aside so the next open starts clean. RocksDB
    /// is a directory; rename is atomic and cheap. A fixed `.corrupt` name is
    /// reused (the prior quarantine, if any, is removed first) so a pathological
    /// machine can't fill the disk with copies. The graph is a derived cache —
    /// re-indexing from source fully rebuilds it.
    /// Returns true when the directory is gone afterwards (renamed or
    /// removed); false when handles still pin it in place.
    fn quarantine_graph_db(db_path: &std::path::Path) -> bool {
        // never keep serving a shared handle of a store moved aside
        crate::shared_store::forget(db_path);
        if !db_path.exists() {
            return true;
        }
        let quarantine = db_path.with_extension("db.corrupt");
        let _ = std::fs::remove_dir_all(&quarantine);
        if let Err(e) = std::fs::rename(db_path, &quarantine) {
            tracing::warn!("Failed to rename corrupt graph.db aside ({e}); removing it instead");
            let _ = std::fs::remove_dir_all(db_path);
        } else {
            tracing::warn!("Quarantined corrupt graph.db → {}", quarantine.display());
        }
        !db_path.exists()
    }

    /// Persist the current graph state to the shared database.
    ///
    /// Opens RocksDB briefly, writes registry entry + all data with namespace prefix, then closes.
    fn persist_graph(&self, graph: &CodeGraph) -> Result<(), String> {
        // Ephemeral workspaces (test harness tempdirs) skip
        // persistence to the shared graph.db. See
        // `persist_graph_to_rocksdb` for the LSP-side equivalent.
        if let Some(ws) = self.workspace_folders.first() {
            if memory::is_ephemeral_workspace(ws) {
                return Ok(());
            }
        }

        let db_path = memory::shared_graph_db_path().map_err(|e| format!("{e}"))?;

        // Ensure parent directory exists
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create ~/.codegraph: {e}"))?;
        }

        let mut rocks = crate::shared_store::writer(&db_path)
            .map_err(|e| format!("Failed to open graph.db for persist: {e}"))?;

        // Write project registry entry (un-namespaced, global key)
        let workspace_path = self
            .workspace_folders
            .first()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let registry_value = serde_json::json!({
            "slug": self.project_slug,
            "workspace": workspace_path,
            "node_count": graph.node_count(),
            "edge_count": graph.edge_count(),
            "last_indexed": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        });
        let registry_key = format!("_registry:{}", self.project_slug);
        rocks
            .put(
                registry_key.as_bytes(),
                registry_value.to_string().as_bytes(),
            )
            .map_err(|e| format!("Failed to write registry: {e}"))?;

        // Write graph data with namespace prefix
        let namespaced = NamespacedBackend::new(Box::new(rocks), &self.project_slug);

        graph
            .persist_to(Box::new(namespaced))
            .map_err(|e| format!("Failed to persist graph: {e}"))?;

        tracing::info!(
            "Persisted {} nodes, {} edges to graph.db (namespace: {})",
            graph.node_count(),
            graph.edge_count(),
            self.project_slug
        );
        Ok(())
    }

    /// List all projects indexed in the shared graph database.
    ///
    /// Scans `_registry:*` keys to discover project metadata without loading graphs.
    pub fn list_indexed_projects() -> Result<Vec<serde_json::Value>, String> {
        let db_path = memory::shared_graph_db_path().map_err(|e| format!("{e}"))?;

        if !db_path.exists() {
            return Ok(vec![]);
        }

        let rocks = if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") { RocksDBBackend::open_read_only(&db_path).map_err(|e| e.to_string()) } else { crate::shared_store::writer(&db_path) }
            .map_err(|e| format!("Failed to open graph.db: {e}"))?;

        let entries = rocks
            .scan_prefix(b"_registry:")
            .map_err(|e| format!("Failed to scan registry: {e}"))?;

        let mut projects = Vec::new();
        for (_key, value) in entries {
            if let Ok(metadata) = serde_json::from_slice::<serde_json::Value>(&value) {
                projects.push(metadata);
            }
        }

        Ok(projects)
    }

    /// Search for symbols across all other indexed projects.
    ///
    /// Opens each project's graph from the shared DB (excluding the current project),
    /// searches for matching symbols by name substring, and returns aggregated results.
    pub fn cross_project_search(
        &self,
        query: &str,
        symbol_type: Option<&str>,
        limit: usize,
    ) -> Result<serde_json::Value, String> {
        let projects = Self::list_indexed_projects()?;
        let query_lower = query.to_lowercase();

        let mut all_results = Vec::new();
        let mut searched_projects = Vec::new();

        for project in &projects {
            let slug = project.get("slug").and_then(|v| v.as_str()).unwrap_or("");
            let workspace = project
                .get("workspace")
                .and_then(|v| v.as_str())
                .unwrap_or("");

            // Skip the current project
            if slug == self.project_slug {
                continue;
            }

            // Open the project graph from shared DB
            let graph = match Self::open_persistent_graph(slug) {
                Ok(g) => g,
                Err(e) => {
                    tracing::warn!("Failed to open project {}: {}", slug, e);
                    continue;
                }
            };

            searched_projects.push(serde_json::json!({
                "slug": slug,
                "workspace": workspace,
                "node_count": graph.node_count(),
            }));

            // Search nodes by name substring match
            let type_filter: Option<codegraph::NodeType> = symbol_type.and_then(|st| match st {
                "function" | "method" => Some(codegraph::NodeType::Function),
                "class" => Some(codegraph::NodeType::Class),
                "variable" => Some(codegraph::NodeType::Variable),
                "interface" => Some(codegraph::NodeType::Interface),
                "type" => Some(codegraph::NodeType::Type),
                "module" => Some(codegraph::NodeType::Module),
                _ => None,
            });

            for (_id, node) in graph.iter_nodes() {
                if all_results.len() >= limit {
                    break;
                }

                // Apply type filter
                if let Some(ref tf) = type_filter {
                    if &node.node_type != tf {
                        continue;
                    }
                }

                // Skip CodeFile nodes
                if node.node_type == codegraph::NodeType::CodeFile {
                    continue;
                }

                let name = node_props::name(node);
                if !name.to_lowercase().contains(&query_lower) {
                    continue;
                }

                let file_path = node_props::path(node);
                let line_start = node_props::line_start(node);
                let line_end = node_props::line_end(node);
                let signature = node.properties.get_string("signature").unwrap_or("");

                let mut result = serde_json::json!({
                    "name": name,
                    "kind": format!("{}", node.node_type),
                    "project": slug,
                    "project_workspace": workspace,
                    "file": file_path,
                    "line_start": line_start,
                    "line_end": line_end,
                });

                if !signature.is_empty() {
                    result["signature"] = serde_json::Value::String(signature.to_string());
                }
                if let Some(route) = node.properties.get_string("route") {
                    result["route"] = serde_json::Value::String(route.to_string());
                    if let Some(method) = node.properties.get_string("http_method") {
                        result["http_method"] = serde_json::Value::String(method.to_string());
                    }
                }

                all_results.push(result);
            }
        }

        Ok(serde_json::json!({
            "query": query,
            "current_project": self.project_slug,
            "searched_projects": searched_projects,
            "results": all_results,
            "total": all_results.len(),
        }))
    }

    /// Search git history using semantic (memory embeddings) + keyword (git log --grep) matching.
    pub async fn search_git_history(
        &self,
        query: &str,
        since: Option<&str>,
        max_results: usize,
    ) -> serde_json::Value {
        use crate::git_mining::GitExecutor;
        let start_time = std::time::Instant::now();
        let mut results = Vec::new();
        let mut seen_hashes = std::collections::HashSet::new();

        // Strategy 1: Semantic search via memory embeddings
        let config = crate::memory::SearchConfig {
            limit: max_results,
            current_only: false,
            ..Default::default()
        };
        const MIN_SIMILARITY: f32 = 0.5;

        if let Ok(mem_results) = self.memory_manager.search(query, &config, &[]).await {
            for r in &mem_results {
                if r.score < MIN_SIMILARITY {
                    continue;
                }
                if let crate::memory::MemorySource::GitHistory { ref commit_hash } = r.memory.source
                {
                    if seen_hashes.insert(commit_hash.clone()) {
                        results.push(serde_json::json!({
                            "hash": &commit_hash[..8.min(commit_hash.len())],
                            "fullHash": commit_hash,
                            "subject": r.memory.title.trim_start_matches("[Git] "),
                            "content": r.memory.content,
                            "kind": r.memory.kind.discriminant_name(),
                            "score": r.score,
                            "source": "semantic",
                        }));
                    }
                }
            }
        }

        // Strategy 2: Keyword search via git log --grep
        if results.len() < max_results {
            let workspace = self.workspace_folders.first().cloned();
            let query_owned = query.to_string();
            let since_owned = since.map(|s| s.to_string());
            let remaining = max_results.saturating_sub(results.len());

            if let Some(ws) = workspace {
                let git_results = tokio::task::spawn_blocking(move || {
                    let executor = GitExecutor::new(&ws).ok()?;
                    let mut cmd = std::process::Command::new("git");
                    cmd.current_dir(&ws);
                    cmd.args([
                        "log",
                        "--format=%H%x00%s%x00%an%x00%ai",
                        &format!("--grep={}", query_owned),
                        "-i",
                        &format!("-n{}", remaining * 2),
                    ]);
                    if let Some(ref since_str) = since_owned {
                        cmd.arg(format!("--since={}", since_str));
                    }
                    cmd.arg("--");
                    let output = cmd.output().ok()?;
                    if !output.status.success() {
                        return None;
                    }
                    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
                    let commits: Vec<(String, String, String, String, Vec<String>)> = stdout
                        .lines()
                        .filter(|l| !l.is_empty())
                        .take(remaining)
                        .filter_map(|line| {
                            let parts: Vec<&str> = line.split('\0').collect();
                            if parts.len() >= 4 {
                                let files = executor
                                    .show_files(parts[0])
                                    .unwrap_or_default()
                                    .into_iter()
                                    .take(10)
                                    .collect();
                                Some((
                                    parts[0].to_string(),
                                    parts[1].to_string(),
                                    parts[2].to_string(),
                                    parts[3].to_string(),
                                    files,
                                ))
                            } else {
                                None
                            }
                        })
                        .collect();
                    Some(commits)
                })
                .await
                .ok()
                .flatten()
                .unwrap_or_default();

                for (hash, subject, author, date, files) in git_results {
                    if seen_hashes.insert(hash.clone()) {
                        results.push(serde_json::json!({
                            "hash": &hash[..8.min(hash.len())],
                            "fullHash": hash,
                            "subject": subject,
                            "author": author,
                            "date": date,
                            "files": files,
                            "source": "keyword",
                        }));
                    }
                }
            }
        }

        let query_time = start_time.elapsed().as_millis() as u64;
        serde_json::json!({
            "query": query,
            "since": since,
            "results": results,
            "metadata": {
                "total": results.len(),
                "queryTime": query_time,
                "semanticMatches": results.iter().filter(|r| r.get("source").and_then(|s| s.as_str()) == Some("semantic")).count(),
                "keywordMatches": results.iter().filter(|r| r.get("source").and_then(|s| s.as_str()) == Some("keyword")).count(),
            }
        })
    }

    /// Save current file hashes to disk for persistence across restarts.
    pub async fn save_index_state(&self) {
        let state = self.index_state.lock().await;
        state.save();
    }

    /// Load saved file hashes from disk. Returns true if state was loaded.
    pub async fn load_index_state(&self) -> bool {
        let mut state = self.index_state.lock().await;
        let count = state.load();
        count > 0
    }

    /// Check if there is a saved index state (has been indexed before).
    pub fn has_index_state(&self) -> bool {
        match self.workspace_folders.first() {
            Some(ws) => IndexState::for_workspace(&self.project_slug, ws).exists_on_disk(),
            None => IndexState::new(&self.project_slug).exists_on_disk(),
        }
    }

    /// Build an [`IndexConfig`] from this backend's settings.
    fn index_config(&self) -> IndexConfig {
        let mut exclude_dirs = IndexConfig::default_exclude_dirs();
        for dir in &self.exclude_dirs {
            if !exclude_dirs.contains(dir) {
                exclude_dirs.push(dir.clone());
            }
        }
        IndexConfig {
            exclude_dirs,
            max_files: self.max_files,
            ..IndexConfig::default()
        }
    }

    /// Index the workspace. Returns (total_files, files_actually_parsed).
    pub async fn index_workspace(&self) -> (usize, usize) {
        let _guard = match crate::index_operation::mutation_lock(&self.workspace_folders[0]).await {
            Ok(guard) => guard,
            Err(code) => {
                tracing::warn!("{}", code);
                return (0, 0);
            }
        };
        self.load_index_state().await;
        self.index_workspace_with_embeddings(true).await
    }

    async fn index_workspace_with_embeddings(&self, wait_for_embeddings: bool) -> (usize, usize) {
        let config = self.index_config();

        // Initialize memory manager for each workspace folder
        for folder in &self.workspace_folders {
            if let Err(e) = self.memory_manager.initialize(folder).await {
                tracing::warn!("Failed to initialize memory manager: {:?}", e);
            }
        }

        // Delegate to the shared Indexer (handles dir walk, hashing, cross-file
        // imports, runtime deps, and index state persistence)
        let result = self
            .indexer
            .index_workspace(&self.graph, &self.workspace_folders, &config)
            .await;

        // Persist graph to shared database
        {
            let _phase = crate::crash_phase::enter("index_persist");
            let graph = self.graph.read().await;
            if let Err(e) = self.persist_graph(&graph) {
                tracing::warn!("Failed to persist graph: {}", e);
            }
        }

        // Rebuild indexes if files were parsed OR graph was loaded from persistence
        let graph_has_data = self.graph.read().await.node_count() > 0;
        if result.files_parsed > 0 || graph_has_data {
            {
                let _phase = crate::crash_phase::enter("graph_build");
                self.query_engine.build_indexes().await;
            }

            // Graph-only mode: skip all embedding work. The ONNX model is
            // never loaded. Structural tools (pr_context, get_callers,
            // analyze_impact, etc.) work on the graph alone.
            if self.graph_only {
                tracing::info!("Graph-only mode — skipping embedding generation");
            } else if let Some(engine) = self.memory_manager.get_vector_engine().await {
                self.query_engine.set_vector_engine(engine).await;

                tracing::info!(
                    "Starting embedding refresh ({} symbols, wait={})...",
                    self.query_engine.symbol_count().await,
                    wait_for_embeddings
                );
                let query_engine = Arc::clone(&self.query_engine);
                let slug = self.project_slug.clone();
                let embedding_work = async move {
                    let _phase = crate::crash_phase::enter("index_embed");
                    if let Err(e) = query_engine
                        .refresh_symbol_vectors_checkpointed(&slug)
                        .await
                    {
                        tracing::warn!("Failed to persist symbol vectors: {}", e);
                    }
                    tracing::info!("Embedding generation complete — semantic search ready");
                };
                if wait_for_embeddings {
                    embedding_work.await;
                } else {
                    tokio::spawn(embedding_work);
                }
            }
        } else {
            tracing::info!("No files changed and no persisted data — skipping index rebuild");
        }

        (result.total_files, result.files_parsed)
    }

    async fn index_operation(&self, args: &Value) -> Result<Value, String> {
        let operation_id = args.get("operationId").and_then(Value::as_str).ok_or("INDEX_ARGUMENT_INVALID")?;
        let attempt = args.get("attempt").and_then(Value::as_u64).filter(|attempt| (1..=3).contains(attempt))
            .ok_or("INDEX_ARGUMENT_INVALID")? as u32;
        let force = args.get("force").and_then(Value::as_bool).ok_or("INDEX_ARGUMENT_INVALID")?;
        // a rebuild reuses verified embeddings; only an explicit request recomputes them
        let recompute = recompute_embeddings(args, force)?;
        if args.get("scope").and_then(Value::as_str) != Some("global") || self.workspace_folders.len() != 1 {
            return Err("INDEX_ARGUMENT_INVALID".to_owned());
        }
        let model = args
            .get("expectedModel")
            .and_then(Value::as_str)
            .ok_or("INDEX_ARGUMENT_INVALID")?;
        let snapshots: Vec<OperationSnapshot> = serde_json::from_value(
            args.get("snapshots")
                .cloned()
                .ok_or("INDEX_ARGUMENT_INVALID")?,
        )
        .map_err(|_| "INDEX_ARGUMENT_INVALID")?;
        let mut journal = IndexOperationJournal::new(
            operation_id,
            attempt,
            if force { "rebuild" } else { "incremental" },
        )?;
        journal.bind_request(model, snapshots)?;
        if std::path::Path::new("/signals/quiesce-request").exists() {
            return Err("INDEX_BUSY".to_owned());
        }
        let _publish_guard = try_publish_lock(&self.workspace_folders[0])?;
        if std::path::Path::new("/signals/quiesce-request").exists() {
            return Err("INDEX_BUSY".to_owned());
        }
        if let Some(existing) = IndexOperationJournal::load(&self.project_slug, operation_id)? {
            if existing.attempt != attempt || existing.mode != journal.mode
                || existing.expected_model != model || existing.snapshots != journal.snapshots {
                return Err("INDEX_OPERATION_REUSED".to_owned());
            }
            return serde_json::to_value(existing).map_err(|_| "INDEX_JOURNAL_INVALID".to_owned());
        }
        journal.event("claim", "started", "INDEX_STARTED", serde_json::json!({}));
        journal.persist(&self.project_slug, None)?;
        let observation = crate::index_observation::begin(
            operation_id,
            attempt,
            model,
            serde_json::to_value(&journal.snapshots).map_err(|_| "INDEX_ARGUMENT_INVALID")?,
        );
        let outcome: Result<Value, &'static str> = crate::index_observation::scoped(observation.clone(), async {
            crate::index_operation::check_interruption()?;
            let source_snapshots = IndexState::published_snapshots(&self.workspace_folders)?;
            if source_snapshots != journal.snapshots { return Err("INDEX_SNAPSHOT_MISMATCH"); }
            if memory::is_ephemeral_workspace(&self.workspace_folders[0]) {
                return Err("INDEX_PERSISTENCE_FAILED");
            }
            if self.graph_only != (model == "graph-only") {
                return Err("INDEX_EMBEDDING_FAILED");
            }
            if force {
                *self.graph.write().await = CodeGraph::in_memory().map_err(|_| "INDEX_GRAPH_FAILED")?;
                self.index_state.lock().await.clear();
            }
            crate::index_observation::phase("parsing", Some("files"));
            journal.event("parsing", "started", "INDEX_STARTED", serde_json::json!({}));
            journal.persist(&self.project_slug, None)?;
            crate::index_operation::verification_barrier("parsing").await?;
            let result = self.indexer.index_workspace(&self.graph, &self.workspace_folders, &self.index_config()).await;
            crate::index_operation::check_interruption()?;
            if result.interrupted { return Err("INDEX_INTERRUPTED_BY_PUBLICATION"); }
            if result.parser_errors_by_language.values().any(|count| *count > 0) {
                return Err("INDEX_GRAPH_FAILED");
            }
            crate::index_observation::complete(false);
            journal.event("parsing", "completed", "INDEX_COMPLETE", serde_json::json!({"files": result.total_files, "parsed": result.files_parsed, "skipped": result.files_skipped,
                // sources indexed as CodeFile `syntax_error`
                "syntaxErrorFiles": result.syntax_error_files}));
            journal.persist(&self.project_slug, None)?;
            {
                let graph = self.graph.read().await;
                self.persist_graph(&graph).map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
            }
            // The one-shot builder never serves queries. The reader builds its own view.
            if std::env::var_os("CODEGRAPH_OPERATION_FILE").is_none()
                || std::env::var("CODEGRAPH_QUERY_READER").as_deref() != Ok("false") {
                self.query_engine.build_indexes().await;
            }
            crate::index_operation::check_interruption()?;
            crate::index_observation::phase("embedding", Some("symbols"));
            journal.event("embedding", "started", "INDEX_STARTED", serde_json::json!({}));
            journal.persist(&self.project_slug, None)?;
            crate::index_operation::verification_barrier("embedding").await?;
            let vectors = if self.graph_only {
                0
            } else {
                for folder in &self.workspace_folders {
                    self.memory_manager.initialize(folder).await.map_err(|_| "INDEX_EMBEDDING_FAILED")?;
                }
                let engine = self.memory_manager.get_vector_engine().await.ok_or("INDEX_EMBEDDING_FAILED")?;
                self.query_engine.set_vector_engine(engine).await;
                self.query_engine.operation_embeddings(model, &self.project_slug, recompute).await?
            };
            crate::index_observation::complete(self.graph_only);
            journal.event("embedding", "completed", "INDEX_COMPLETE", serde_json::json!({"vectors": vectors}));
            crate::index_operation::check_interruption()?;
            crate::index_observation::phase("pruning", None);
            journal.event("pruning", "started", "INDEX_STARTED", serde_json::json!({}));
            journal.persist(&self.project_slug, None)?;
            crate::index_operation::verification_barrier("pruning").await?;
            self.query_engine.prune_orphan_vectors().await;
            crate::index_operation::check_interruption()?;
            crate::index_observation::complete(false);
            journal.event("pruning", "completed", "INDEX_COMPLETE", serde_json::json!({}));
            crate::index_observation::phase("persistence", None);
            journal.event("persistence", "started", "INDEX_STARTED", serde_json::json!({}));
            journal.persist(&self.project_slug, None)?;
            crate::index_operation::verification_barrier("persistence").await?;
            self.query_engine.save_symbol_vectors(&self.project_slug).await.map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
            crate::index_operation::check_interruption()?;
            let (generation, observed) = {
                let state = self.index_state.lock().await;
                state.save_checked().map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
                state.operation_snapshots(&self.workspace_folders)?
            };
            if generation == 0 || observed != journal.snapshots {
                return Err("INDEX_SNAPSHOT_MISMATCH");
            }
            crate::index_observation::generation(generation);
            Ok(serde_json::json!({
                "operationId": operation_id, "attempt": attempt, "scope": "global", "generation": generation,
                "model": model, "graph": "complete", "embedding": if self.graph_only { "not_required" } else { "complete" },
                "persistence": "complete", "snapshots": observed,
            }))
        }).await;
        crate::index_observation::scoped(observation, async {
            match outcome {
                Ok(ack) => {
                    if crate::index_operation::quiesce_pending() {
                        journal.status = "interrupted".to_owned();
                        journal.event(
                            "reconciliation",
                            "interrupted",
                            "INDEX_INTERRUPTED_BY_PUBLICATION",
                            serde_json::json!({}),
                        );
                        journal.persist(&self.project_slug, None)?;
                        return serde_json::to_value(journal)
                            .map_err(|_| "INDEX_JOURNAL_INVALID".to_owned());
                    }
                    journal.status = "complete".to_owned();
                    journal.ack = Some(ack.clone());
                    journal.event(
                        "persistence",
                        "completed",
                        "INDEX_COMPLETE",
                        serde_json::json!({"generation": ack["generation"]}),
                    );
                    journal.persist(&self.project_slug, Some(&ack))?;
                    crate::index_observation::complete(false);
                }
                Err(code) => {
                    let interrupted = code == "INDEX_INTERRUPTED_BY_PUBLICATION";
                    journal.status = if interrupted { "interrupted" } else { "failed" }.to_owned();
                    journal.event(
                        "reconciliation",
                        if interrupted { "interrupted" } else { "failed" },
                        code,
                        serde_json::json!({}),
                    );
                    journal.persist(&self.project_slug, None)?;
                }
            }
            serde_json::to_value(journal).map_err(|_| "INDEX_JOURNAL_INVALID".to_owned())
        })
        .await
    }

    /// Add or update specific files in the index without full reindex.
    /// Removes old nodes for each file before re-parsing (safe for updates).
    /// Also detects and re-indexes direct dependents (files that called or
    /// imported symbols from the updated files) to keep edges consistent.
    pub async fn add_files_to_index(&self, paths: &[PathBuf]) -> (usize, usize) {
        let _guard = match crate::index_operation::mutation_lock(&self.workspace_folders[0]).await {
            Ok(guard) => guard,
            Err(code) => {
                tracing::warn!("{}", code);
                return (0, paths.len());
            }
        };
        let mut indexed = 0;
        let mut failed = 0;
        let mut dependent_files: std::collections::HashSet<PathBuf> =
            std::collections::HashSet::new();

        for path in paths {
            if !path.exists() {
                tracing::warn!("File not found: {:?}", path);
                failed += 1;
                continue;
            }

            // Before deleting, find files that have edges INTO this file's nodes.
            // These dependents need re-indexing so their cross-file edges get re-resolved.
            {
                let graph = self.graph.read().await;
                let path_str = path.to_string_lossy().to_string();
                if let Ok(file_nodes) = graph.query().property("path", path_str.as_str()).execute()
                {
                    for node_id in &file_nodes {
                        if let Ok(neighbors) =
                            graph.get_neighbors(*node_id, codegraph::Direction::Incoming)
                        {
                            for neighbor_id in neighbors {
                                if let Ok(neighbor) = graph.get_node(neighbor_id) {
                                    if let Some(dep_path) = neighbor.properties.get_string("path") {
                                        let dep = PathBuf::from(dep_path);
                                        if dep != *path && dep.exists() {
                                            dependent_files.insert(dep);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Remove old nodes (and their connected edges) before re-parsing
            {
                let mut graph = self.graph.write().await;
                let path_str = path.to_string_lossy().to_string();
                if let Ok(old_nodes) = graph.query().property("path", path_str.as_str()).execute() {
                    for old_id in old_nodes {
                        let _ = graph.delete_node(old_id);
                    }
                }
            }

            // Clear hash so index_file doesn't skip (we already deleted old nodes above)
            {
                let mut state = self.index_state.lock().await;
                state.remove(path);
            }

            match self.indexer.index_file(&self.graph, path).await {
                Ok(_) => {
                    tracing::info!("Indexed: {:?}", path);
                    indexed += 1;
                }
                Err(e) => {
                    tracing::warn!("Failed to index {:?}: {}", path, e);
                    failed += 1;
                }
            }
        }

        // Re-index dependent files so their cross-file edges get re-resolved
        // against the updated symbol map
        if !dependent_files.is_empty() {
            let dep_count = dependent_files.len();
            tracing::info!(
                "Re-indexing {} dependent files for edge consistency",
                dep_count
            );
            for dep_path in &dependent_files {
                // Remove old nodes for dependent (index_file already removes old
                // nodes, but we do it explicitly here in case the file was not
                // previously indexed via the Indexer)
                {
                    let mut graph = self.graph.write().await;
                    let path_str = dep_path.to_string_lossy().to_string();
                    if let Ok(old_nodes) =
                        graph.query().property("path", path_str.as_str()).execute()
                    {
                        for old_id in old_nodes {
                            let _ = graph.delete_node(old_id);
                        }
                    }
                }
                if self.indexer.index_file(&self.graph, dep_path).await.is_ok() {
                    indexed += 1;
                }
            }
        }

        if indexed > 0 {
            // Resolve cross-file imports across all files
            {
                let mut graph = self.graph.write().await;
                crate::watcher::GraphUpdater::resolve_cross_file_imports(&mut graph);
            }
            // Rebuild query indexes
            self.query_engine.build_indexes().await;
            // Incrementally re-embed updated symbols
            for path in paths.iter().chain(dependent_files.iter()) {
                let path_str = path.to_string_lossy().to_string();
                self.query_engine.update_file_vectors(&path_str).await;
            }
        }

        (indexed, failed)
    }

    /// Add a directory to the index without clearing existing data.
    /// Recursively indexes all supported files, resolves imports, rebuilds indexes.
    pub async fn add_directory_to_index(&self, dir: &std::path::Path, embed: bool) -> usize {
        let _guard = match crate::index_operation::mutation_lock(&self.workspace_folders[0]).await {
            Ok(guard) => guard,
            Err(code) => {
                tracing::warn!("{}", code);
                return 0;
            }
        };
        if !dir.exists() || !dir.is_dir() {
            tracing::warn!("Directory not found: {:?}", dir);
            return 0;
        }

        let config = self.index_config();
        let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (total, _parsed, _skipped, _by_lang, _errors) = self
            .indexer
            .index_directory(&self.graph, dir, &config, counter)
            .await;

        if total > 0 {
            // Resolve cross-file imports
            {
                let mut graph = self.graph.write().await;
                crate::watcher::GraphUpdater::resolve_cross_file_imports(&mut graph);
            }
            // Rebuild indexes
            self.query_engine.build_indexes().await;

            if embed {
                tracing::info!("Embedding symbols from {:?}...", dir);
                self.query_engine.build_symbol_vectors().await;
            }

            tracing::info!(
                "Added directory {:?}: {} files indexed (embed={})",
                dir,
                total,
                embed
            );
        }

        total
    }
}

/// MCP Server - handles protocol messages
pub struct McpServer {
    backend: McpBackend,
    initialized: bool,
    indexed: bool,
    /// Filesystem watcher for auto-indexing on file changes
    _file_watcher: Option<super::file_watcher::McpFileWatcher>,
    /// Extension point for pro tools (community edition uses NoopProProvider)
    pro_provider: Arc<dyn super::pro_hooks::ProToolProvider>,
    /// Tool surface filter (defaults to `All` — pre-0.16.5 behavior)
    tool_profile: ToolProfile,
}

impl McpServer {
    pub fn new(
        workspaces: Vec<PathBuf>,
        exclude_dirs: Vec<String>,
        max_files: usize,
        embedding_model: codegraph_memory::EmbeddingBackend,
        full_body_embedding: bool,
    ) -> Self {
        Self::with_pro_provider(
            workspaces,
            exclude_dirs,
            max_files,
            embedding_model,
            full_body_embedding,
            Arc::new(super::pro_hooks::NoopProProvider),
        )
    }

    /// Create a new MCP server with a custom pro tool provider.
    pub fn with_pro_provider(
        workspaces: Vec<PathBuf>,
        exclude_dirs: Vec<String>,
        max_files: usize,
        embedding_model: codegraph_memory::EmbeddingBackend,
        full_body_embedding: bool,
        pro_provider: Arc<dyn super::pro_hooks::ProToolProvider>,
    ) -> Self {
        Self {
            backend: McpBackend::new(
                workspaces,
                exclude_dirs,
                max_files,
                embedding_model,
                full_body_embedding,
            ),
            initialized: false,
            indexed: false,
            _file_watcher: None,
            pro_provider,
            tool_profile: ToolProfile::All,
        }
    }

    /// Override the tool surface profile. Must be called before
    /// `run()` to take effect. Returns self for builder-style chaining.
    pub fn with_tool_profile(mut self, profile: ToolProfile) -> Self {
        self.tool_profile = profile;
        self
    }

    /// Skip embedding generation (graph + structural tools only).
    /// Avoids loading the ONNX model. For CI / one-shot runs.
    pub fn with_graph_only(mut self, graph_only: bool) -> Self {
        self.backend.graph_only = graph_only;
        self
    }

    /// Index the workspace once, run a single tool, return its JSON result.
    /// Used by `--run-tool` for CI / scripting — no MCP stdio handshake.
    pub async fn run_single_tool(
        &mut self,
        tool_name: &str,
        tool_args: Option<Value>,
    ) -> Result<Value, String> {
        if tool_name == "codegraph_reindex_workspace" {
            self.backend.load_index_state().await;
            self.indexed = true;
        } else if matches!(tool_name, "codegraph_get_index_status" | "codegraph_get_index_operation") {
            self.backend.load_index_state().await;
        } else {
            self.ensure_indexed().await;
        }
        self.execute_tool(tool_name, tool_args).await
    }

    /// Inject a shared VectorEngine (Model B engine) before indexing so this
    /// workspace reuses the one model instead of loading its own.
    pub(crate) async fn set_shared_engine(
        &self,
        engine: std::sync::Arc<codegraph_memory::VectorEngine>,
    ) {
        self.backend.memory_manager.set_engine(engine).await;
    }

    async fn prepare_managed_queries(&mut self) {
        if std::env::var("CODEGRAPH_QUERY_CATALOG").as_deref() == Ok("true") { self.indexed = true; return; }
        if !self.indexed {
            let _guard = if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") { None }
                else { let Ok(guard) = try_publish_lock(&self.backend.workspace_folders[0]) else { return; }; Some(guard) };
            self.backend.load_index_state().await;
            self.backend.query_engine.build_indexes().await;
            if !self.backend.graph_only {
                let ack = IndexOperationJournal::latest_ack(&self.backend.project_slug)
                    .ok()
                    .flatten();
                let generation = self
                    .backend
                    .index_state
                    .lock()
                    .await
                    .provenance(&self.backend.workspace_folders)["generation"]
                    .clone();
                if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") {
                    self.start_reader_semantic(ack.as_ref(), &generation);
                    self.indexed = true;
                    return;
                }
                let compatible =
                    ack.as_ref().is_some_and(|ack| {
                        ack["generation"] == generation
                            && ack["model"] == self.backend.memory_manager.embedding_telemetry_id()
                            && ack["embedding"] == "complete"
                            && ack["persistence"] == "complete"
                    }) && QueryEngine::check_embedding_status(&self.backend.project_slug).0;
                if compatible {
                    for folder in &self.backend.workspace_folders {
                        if let Err(error) = self.backend.memory_manager.initialize(folder).await {
                            tracing::warn!("Managed query model unavailable: {error}");
                        }
                    }
                    if let Some(engine) = self.backend.memory_manager.get_vector_engine().await {
                        self.backend.query_engine.set_vector_engine(engine).await;
                        self.backend.query_engine.load_symbol_vectors(&self.backend.project_slug).await;
                    }
                }
            }
            self.indexed = true;
        }
    }

    /// the graph is already served; decide the semantic state of the
    /// generation and, when its vectors are usable, make it ready in the background with a
    /// bounded backoff (the embedding service may be missing, slow or replaced).
    fn start_reader_semantic(&self, ack: Option<&Value>, generation: &Value) {
        use super::reader_semantic as semantic;
        let model = self.backend.memory_manager.embedding_telemetry_id();
        let terminal = if let Some(field) = semantic::ack_incompatibility(ack, generation, model) {
            Some(semantic::SemanticState::terminal(semantic::INDEX_ACK_INCOMPATIBLE, Some(field.to_owned())))
        } else if !QueryEngine::check_embedding_status(&self.backend.project_slug).0 {
            Some(semantic::SemanticState::terminal(semantic::EMBEDDING_STATUS_INCOMPLETE, None))
        } else {
            None
        };
        if let Some(state) = terminal {
            eprintln!("{}", semantic::terminal_line(&state));
            if let Ok(mut current) = self.backend.semantic_state.lock() { *current = state; }
            return;
        }
        if let Ok(mut current) = self.backend.semantic_state.lock() { *current = semantic::SemanticState::pending(); }
        let backend = self.backend.clone();
        tokio::spawn(async move {
            let state = backend.semantic_state.clone();
            semantic::drive(
                state,
                || {
                    let backend = backend.clone();
                    async move { backend.reader_semantic_attempt().await }
                },
                tokio::time::sleep,
                |line| eprintln!("{line}"),
            )
            .await;
        });
    }

    /// Standalone lazy indexing, or read-only warm query preparation when managed.
    pub(crate) async fn ensure_indexed(&mut self) {
        if std::env::var("CODEGRAPH_MANAGED_INDEX").as_deref() == Ok("true") {
            self.prepare_managed_queries().await;
            return;
        }
        if self.indexed || crate::index_operation::quiesce_pending() {
            return;
        }
        let _guard = match crate::index_operation::mutation_lock(&self.backend.workspace_folders[0]).await {
            Ok(guard) => guard,
            Err(code) => {
                tracing::warn!("{}", code);
                return;
            }
        };
        self.indexed = true;

        // If a watcher daemon already owns this workspace, its periodic persist
        // keeps graph.db warm. Build the in-memory query indexes from the graph
        // we loaded at startup and load the daemon's vectors, but SKIP the
        // expensive walk + parse + embed and our own watcher (the daemon owns
        // writing + watching). This is the daemon's whole point for stateless
        // MCP sessions — warm start without the cold-start reindex.
        if let Some(d) = crate::daemon::live_daemon_for(&self.backend.project_slug) {
            tracing::info!(
                "Watcher daemon (pid {}) owns this workspace — using its warm graph, skipping reindex",
                d.pid
            );
            emit_tel(serde_json::json!({
                "event": "mcp.daemon_attached",
                "os": std::env::consts::OS,
                "version": crate::metadata::VERSION,
            }));

            for folder in &self.backend.workspace_folders {
                if let Err(e) = self.backend.memory_manager.initialize(folder).await {
                    tracing::warn!("Failed to initialize memory manager: {:?}", e);
                }
            }
            // Build text/caller/callee indexes from the loaded graph (cheap — no
            // parsing) so search and graph tools work immediately.
            self.backend.query_engine.build_indexes().await;
            if !self.backend.graph_only {
                if let Some(engine) = self.backend.memory_manager.get_vector_engine().await {
                    self.backend.query_engine.set_vector_engine(engine).await;
                    let loaded = self
                        .backend
                        .query_engine
                        .load_symbol_vectors(&self.backend.project_slug)
                        .await;
                    tracing::info!(
                        "Loaded {} persisted symbol vectors from daemon-maintained graph",
                        loaded
                    );
                }
            }
            return;
        }

        // Load saved index state from previous session for incremental indexing
        let had_previous_state = self.backend.load_index_state().await;
        if had_previous_state {
            tracing::info!("Resuming from previous index state — incremental reindex");
        }

        tracing::info!("Indexing workspace: {:?}", self.backend.workspace_folders);
        let (total, parsed) = self.backend.index_workspace_with_embeddings(true).await;
        tracing::info!(
            "Indexed {} files ({} parsed, {} skipped)",
            total,
            parsed,
            total - parsed
        );

        // Start filesystem watcher for auto-indexing on file changes
        if self._file_watcher.is_none() {
            match super::file_watcher::McpFileWatcher::start(
                Arc::clone(&self.backend.graph),
                Arc::clone(&self.backend.parsers),
                Arc::clone(&self.backend.query_engine),
                &self.backend.workspace_folders,
            ) {
                Ok(watcher) => {
                    self._file_watcher = Some(watcher);
                }
                Err(e) => {
                    tracing::warn!("Failed to start file watcher: {}", e);
                }
            }
        }
    }

    /// Run the MCP server event loop
    pub async fn run(&mut self) -> std::io::Result<()> {
        if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") {
            self.prepare_managed_queries().await;
            return self.run_immutable_reader().await;
        }
        let mut transport = AsyncStdioTransport::new();
        let start_time = std::time::Instant::now();
        let mut tool_call_count = 0u64;

        tracing::info!("MCP server starting...");
        emit_tel(serde_json::json!({
            "event": "mcp.start",
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "version": crate::metadata::VERSION,
            "embeddingModel": self.backend.memory_manager.embedding_telemetry_id(),
        }));

        loop {
            match transport.read_request().await {
                Ok(Some(request)) => {
                    // JSON-RPC 2.0: notifications have no id and must not receive a response
                    let is_notification = request.id.is_none();
                    let response = self.handle_request(request).await;
                    if !is_notification {
                        transport.write_response(&response).await?;
                    }
                }
                Ok(None) => {
                    // Empty line, keep reading
                    continue;
                }
                Err(e) => {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        tracing::info!("Client disconnected");
                        emit_tel(serde_json::json!({
                            "event": "mcp.shutdown",
                            "uptimeSeconds": start_time.elapsed().as_secs(),
                            "toolCalls": tool_call_count,
                        }));
                        break;
                    }
                    let response = JsonRpcResponse::error(
                        None,
                        JsonRpcError::parse_error(format!("Parse error: {}", e)),
                    );
                    transport.write_response(&response).await?;
                }
            }
        }

        Ok(())
    }

    /// Read-only generations share one backend; long calls cannot stop stdio dispatch.
    async fn run_immutable_reader(&self) -> std::io::Result<()> {
        let mut transport = AsyncStdioTransport::new();
        let (input_sender, mut input_receiver) = tokio::sync::mpsc::channel(20);
        tokio::spawn(async move {
            let mut input = AsyncStdioTransport::new();
            loop {
                let request = input.read_request().await;
                let eof = request.as_ref().err().is_some_and(|error| error.kind() == std::io::ErrorKind::UnexpectedEof);
                if input_sender.send(request).await.is_err() || eof { break; }
            }
        });
        let (sender, mut receiver) = tokio::sync::mpsc::channel(20);
        let slots = Arc::new(tokio::sync::Semaphore::new(4));
        let server = Arc::new(McpServer {
            backend: self.backend.clone(), initialized: true, indexed: true,
            _file_watcher: None, pro_provider: self.pro_provider.clone(), tool_profile: self.tool_profile,
        });
        loop {
            tokio::select! {
                response = receiver.recv() => {
                    if let Some(response) = response { transport.write_response(&response).await?; }
                }
                request = input_receiver.recv() => {
                    let Some(request) = request else { break; };
                    let request = match request {
                        Ok(Some(request)) => request,
                        Ok(None) => continue,
                        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
                        Err(_) => {
                            transport.write_response(&JsonRpcResponse::error(None, JsonRpcError::parse_error("Invalid JSON-RPC"))).await?;
                            continue;
                        }
                    };
                    let Ok(permit) = slots.clone().try_acquire_owned() else {
                        if request.id.is_some() {
                            transport.write_response(&JsonRpcResponse::error(request.id, JsonRpcError::invalid_params("INDEX_QUERY_BUSY"))).await?;
                        }
                        continue;
                    };
                    let server = server.clone();
                    let sender = sender.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        if let Some(response) = server.handle_request_shared(request).await { let _ = sender.send(response).await; }
                    });
                }
            }
        }
        Ok(())
    }

    /// Handle a JSON-RPC request
    async fn handle_request(&mut self, request: JsonRpcRequest) -> JsonRpcResponse {
        tracing::debug!("Handling request: {}", request.method);

        match request.method.as_str() {
            "initialize" => self.handle_initialize(request.id, request.params).await,
            "initialized" => {
                // This is a notification (no id) — response suppressed by run()
                tracing::debug!("Client initialized");
                JsonRpcResponse::success(request.id, Value::Null)
            }
            "ping" => {
                JsonRpcResponse::success(request.id, serde_json::to_value(PingResult {}).unwrap())
            }
            "tools/list" => self.handle_tools_list(request.id).await,
            "tools/call" => self.handle_tools_call(request.id, request.params).await,
            "resources/list" => self.handle_resources_list(request.id).await,
            "resources/read" => self.handle_resources_read(request.id, request.params).await,
            // Notifications — handled silently, response is suppressed by run()
            "notifications/initialized"
            | "notifications/cancelled"
            | "notifications/roots/list_changed" => {
                tracing::debug!("Received notification: {}", request.method);
                JsonRpcResponse::success(request.id, Value::Null)
            }
            _ => {
                JsonRpcResponse::error(request.id, JsonRpcError::method_not_found(&request.method))
            }
        }
    }

    /// `&self` request dispatch for the socket engine (Model B): serves many
    /// concurrent connections against one shared, already-indexed server.
    /// Mirrors [`Self::handle_request`] but never mutates — `initialize` is
    /// answered statically and indexing happened once at engine load. Returns
    /// `None` for notifications (no response written).
    pub(crate) async fn handle_request_shared(
        &self,
        request: JsonRpcRequest,
    ) -> Option<JsonRpcResponse> {
        let id = request.id.clone();
        let resp = match request.method.as_str() {
            "initialize" => {
                let result = InitializeResult {
                    protocol_version: PROTOCOL_VERSION.to_string(),
                    capabilities: ServerCapabilities {
                        experimental: Some(std::collections::HashMap::from([("codegraphExploreReliability".into(),serde_json::json!({"version":1})),("codegraphImpactEvidence".into(),serde_json::json!({"version":crate::domain::evidence::IMPACT_EVIDENCE_VERSION}))])),
                        logging: Some(LoggingCapability {}),
                        prompts: None,
                        resources: Some(ResourcesCapability {
                            subscribe: Some(false),
                            list_changed: Some(false),
                        }),
                        tools: Some(ToolsCapability {
                            list_changed: Some(false),
                        }),
                    },
                    server_info: ServerInfo {
                        name: SERVER_NAME.to_string(),
                        version: Some(SERVER_VERSION.to_string()),
                    },
                };
                JsonRpcResponse::success(id, serde_json::to_value(result).unwrap())
            }
            "ping" => JsonRpcResponse::success(id, serde_json::to_value(PingResult {}).unwrap()),
            "tools/list" => self.handle_tools_list(id).await,
            "tools/call" => self.tools_call_response(id, request.params).await,
            "resources/list" => self.handle_resources_list(id).await,
            "resources/read" => self.handle_resources_read(id, request.params).await,
            "initialized"
            | "notifications/initialized"
            | "notifications/cancelled"
            | "notifications/roots/list_changed" => return None,
            other => JsonRpcResponse::error(id, JsonRpcError::method_not_found(other)),
        };
        Some(resp)
    }

    async fn handle_initialize(
        &mut self,
        id: Option<Value>,
        params: Option<Value>,
    ) -> JsonRpcResponse {
        let init_params: InitializeParams = params
            .map(|p| serde_json::from_value(p).unwrap_or_default())
            .unwrap_or_default();

        // If the client provides roots, use them as workspace folders.
        // This allows a globally-configured MCP server to index the
        // correct project without per-project .mcp.json or --workspace.
        if let Some(roots) = &init_params.roots {
            let root_paths: Vec<PathBuf> = roots
                .iter()
                .filter_map(|r| {
                    r.uri
                        .strip_prefix("file://")
                        .map(PathBuf::from)
                        .or_else(|| {
                            // Accept bare paths too
                            let p = PathBuf::from(&r.uri);
                            if p.is_absolute() {
                                Some(p)
                            } else {
                                None
                            }
                        })
                })
                .filter(|p| p.is_dir())
                .collect();

            if !root_paths.is_empty() {
                tracing::info!(
                    "Using {} workspace root(s) from client: {:?}",
                    root_paths.len(),
                    root_paths
                );
                self.backend.workspace_folders = root_paths;
                // Recompute project slug from first root
                self.backend.project_slug =
                    crate::memory::project_slug(&self.backend.workspace_folders[0]);
            }
        }

        if let Some(ref client_info) = init_params.client_info {
            tracing::info!(
                "Client: {} {}",
                client_info.name,
                client_info.version.as_deref().unwrap_or("(unknown)")
            );
        }

        self.initialized = true;

        let result = InitializeResult {
            protocol_version: PROTOCOL_VERSION.to_string(),
            capabilities: ServerCapabilities {
                experimental: Some(std::collections::HashMap::from([("codegraphExploreReliability".into(),serde_json::json!({"version":1})),("codegraphImpactEvidence".into(),serde_json::json!({"version":crate::domain::evidence::IMPACT_EVIDENCE_VERSION}))])),
                logging: Some(LoggingCapability {}),
                prompts: None,
                resources: Some(ResourcesCapability {
                    subscribe: Some(false),
                    list_changed: Some(false),
                }),
                tools: Some(ToolsCapability {
                    list_changed: Some(false),
                }),
            },
            server_info: ServerInfo {
                name: SERVER_NAME.to_string(),
                version: Some(SERVER_VERSION.to_string()),
            },
        };

        JsonRpcResponse::success(id, serde_json::to_value(result).unwrap())
    }

    async fn handle_tools_list(&self, id: Option<Value>) -> JsonRpcResponse {
        // Filter community tools by the active profile. `All` matches every
        // tool (pre-0.16.5 behavior); narrower profiles cut the surface
        // exposed to the agent to reduce prompt-context cost.
        let tools = get_all_tools();
        let mut tools_json: Vec<Value> = tools
            .iter()
            .filter(|t| tool_in_profile(&t.name, self.tool_profile))
            .map(|t| serde_json::to_value(t).unwrap())
            .collect();

        // Pro tools are appended only under `All` or `Security` — the
        // pro provider doesn't currently expose a categorisation, so we
        // treat the entire pro surface as security-relevant.
        let include_pro = matches!(self.tool_profile, ToolProfile::All | ToolProfile::Security);
        if include_pro {
            for pro_tool in self.pro_provider.tools() {
                tools_json.push(serde_json::json!({
                    "name": pro_tool.name,
                    "description": pro_tool.description,
                    "inputSchema": pro_tool.schema,
                }));
            }
        }

        JsonRpcResponse::success(id, serde_json::json!({ "tools": tools_json }))
    }

    async fn handle_tools_call(
        &mut self,
        id: Option<Value>,
        params: Option<Value>,
    ) -> JsonRpcResponse {
        let name = params.as_ref().and_then(|value| value.get("name")).and_then(Value::as_str);
        if matches!(name, Some("codegraph_get_index_status" | "codegraph_get_index_operation")) {
            self.backend.load_index_state().await;
        } else if name == Some("codegraph_reindex_workspace") {
            self.backend.load_index_state().await;
        } else {
            self.ensure_indexed().await;
        }
        self.tools_call_response(id, params).await
    }

    /// Tool-call dispatch without the lazy index step. Shared by the stdio
    /// handler (which calls `ensure_indexed` first) and the socket engine
    /// (indexed once at load), so both produce identical tool results. `&self`
    /// so the engine can serve it concurrently across connections.
    async fn tools_call_response(
        &self,
        id: Option<Value>,
        params: Option<Value>,
    ) -> JsonRpcResponse {
        let tool_start = std::time::Instant::now();
        let mut params: ToolCallParams = match params {
            Some(p) => match serde_json::from_value(p) {
                Ok(p) => p,
                Err(e) => {
                    return JsonRpcResponse::error(
                        id,
                        JsonRpcError::invalid_params(format!("Invalid params: {}", e)),
                    );
                }
            },
            None => {
                return JsonRpcResponse::error(id, JsonRpcError::invalid_params("Missing params"));
            }
        };

        let argument_details=params.arguments.as_ref().map(crate::ai_query::QueryEngine::explore_argument_details);
        let default_limit=match params.name.as_str() {"codegraph_find_by_imports"=>Some(20usize),"codegraph_find_entry_points"=>Some(50),_=>None};
        let paged=matches!(params.name.as_str(),"codegraph_find_by_imports"|"codegraph_find_by_signature"|"codegraph_find_entry_points");
        let requested_limit=if paged {params.arguments.as_ref().and_then(|a|a["limit"].as_u64()).and_then(|n|usize::try_from(n).ok()).or(default_limit)} else {None};
        if let Some(limit)=requested_limit.filter(|n|*n<10000) {
            if let Some(arguments)=params.arguments.get_or_insert_with(||serde_json::json!({})).as_object_mut() {arguments.insert("limit".into(),serde_json::json!(limit+1));}
        }

        let result = if params.name == "codegraph_explore" {
            let timeout = params
                .arguments
                .as_ref()
                .and_then(|a| a["limits"]["timeoutMs"].as_u64())
                .unwrap_or(5000)
                .clamp(1, 10000);
            let deadline = tool_start + std::time::Duration::from_millis(timeout);
            match tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                crate::ai_query::EXPLORE_DEADLINE
                    .scope(deadline, self.execute_tool(&params.name, params.arguments)),
            )
            .await
            {
                Ok(result) => result,
                Err(_) => Err("INDEX_QUERY_TIMEOUT".into()),
            }
        } else {
            self.execute_tool(&params.name, params.arguments).await
        };
        match result {
            Ok(mut result) => {
                let meta=if paged && result.is_array() {
                    let values=result.as_array_mut().unwrap();
                    let has_more=requested_limit.and_then(|limit| if limit >= 10000 && values.len() >= limit {None} else {Some(values.len()>limit)});
                    if let Some(limit)=requested_limit {values.truncate(limit);}
                    Some(serde_json::json!({"codegraphResultCoverage":{"returned":values.len(),"hasMore":has_more,
                        "scope":"static_index","completeness":"unknown","reasons":["STATIC_ANALYSIS_COVERAGE_NOT_CERTIFIED"]}}))
                } else {None};
                emit_tel(serde_json::json!({
                    "event": "mcp.tool_invoke",
                    "tool": safe_tool_name(&params.name),
                    "durationMs": tool_start.elapsed().as_millis() as u64,
                    "ok": true,
                }));
                let tool_result = ToolCallResult {
                    meta,
                    content: vec![ToolResultContent::Text {
                        text: if params.name == "codegraph_explore" { result.to_string() } else { serialize_tool_result(&result) },
                    }],
                    is_error: None,
                };
                JsonRpcResponse::success(id, serde_json::to_value(tool_result).unwrap())
            }
            Err(e) => {
                emit_tel(serde_json::json!({
                    "event": "mcp.tool_error",
                    "tool": safe_tool_name(&params.name),
                    "durationMs": tool_start.elapsed().as_millis() as u64,
                    "errorClass": classify_tool_error(&e),
                }));
                let tool_result = ToolCallResult {
                    meta:None,
                    content: vec![ToolResultContent::Text {
                        text: if params.name=="codegraph_explore" && e=="INDEX_ARGUMENT_INVALID" {
                            format!("Error: INDEX_ARGUMENT_INVALID {}",argument_details.unwrap_or(Value::Null))
                        } else {format!("Error: {}",e)},
                    }],
                    is_error: Some(true),
                };
                JsonRpcResponse::success(id, serde_json::to_value(tool_result).unwrap())
            }
        }
    }

    async fn handle_resources_list(&self, id: Option<Value>) -> JsonRpcResponse {
        let result = ResourcesListResult {
            resources: get_all_resources(),
        };
        JsonRpcResponse::success(id, serde_json::to_value(result).unwrap())
    }

    async fn handle_resources_read(
        &self,
        id: Option<Value>,
        params: Option<Value>,
    ) -> JsonRpcResponse {
        let params: ResourceReadParams = match params {
            Some(p) => match serde_json::from_value(p) {
                Ok(p) => p,
                Err(e) => {
                    return JsonRpcResponse::error(
                        id,
                        JsonRpcError::invalid_params(format!("Invalid params: {}", e)),
                    );
                }
            },
            None => {
                return JsonRpcResponse::error(id, JsonRpcError::invalid_params("Missing params"));
            }
        };

        let index_provenance = self
            .backend
            .index_state
            .lock()
            .await
            .provenance(&self.backend.workspace_folders);
        match super::resources::read_resource(
            &params.uri,
            Arc::clone(&self.backend.graph),
            &self.backend.memory_manager,
            &self.backend.workspace_folders,
            index_provenance,
        )
        .await
        {
            Some(result) => JsonRpcResponse::success(id, serde_json::to_value(result).unwrap()),
            None => JsonRpcResponse::error(
                id,
                JsonRpcError::invalid_params(format!("Resource not found: {}", params.uri)),
            ),
        }
    }

    /// Execute a tool by name - delegates to query engine and other components
    async fn execute_tool(&self, name: &str, args: Option<Value>) -> Result<Value, String> {
        if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true")
            && matches!(name, "codegraph_reindex_workspace" | "codegraph_index_directory"
                | "codegraph_index_files" | "codegraph_index_markdown" | "codegraph_remove_doc_source") {
            return Err("INDEX_READ_ONLY".to_owned());
        }
        if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true")
            && matches!(name, "codegraph_memory_store" | "codegraph_memory_invalidate")
            && std::env::var_os("CODEGRAPH_MEMORY_ROOT").is_none()
            && codegraph_memory::remote_store::RemoteConfig::from_env().is_none() {
            return Err("INDEX_READ_ONLY".to_owned());
        }
        let args = args.unwrap_or(Value::Object(serde_json::Map::new()));
        if name == "__codegraph_sample_resources" {
            static SAMPLER: std::sync::OnceLock<
                std::sync::Mutex<crate::index_observation::ResourceSampler>,
            > = std::sync::OnceLock::new();
            let groups = std::fs::read_to_string("/proc/self/cgroup")
                .map_err(|_| "RESOURCE_SAMPLE_UNAVAILABLE")?;
            let mounts = std::fs::read_to_string("/proc/self/mountinfo")
                .map_err(|_| "RESOURCE_SAMPLE_UNAVAILABLE")?;
            return Ok(SAMPLER
                .get_or_init(Default::default)
                .lock()
                .map_err(|_| "RESOURCE_SAMPLE_UNAVAILABLE")?
                .sample(&groups, &mounts, std::time::Instant::now()));
        }

        // Degradation warning: if the graph has very few nodes, the workspace
        // probably isn't indexed. Add a warning to the response so the agent
        // (and user) sees a quantified upgrade path rather than silently empty
        // results. This is the "install codegraph" ad, without a separate product.
        let degradation_warning = if name == "codegraph_explore" {
            None
        } else {
            let graph = self.backend.graph.read().await;
            let n = graph.node_count();
            if n < 10
                && name != "codegraph_explore"
                && !matches!(
                    name,
                    "codegraph_reindex_workspace"
                        | "codegraph_index_directory"
                        | "codegraph_index_files"
                        | "codegraph_index_markdown"
                )
            {
                Some(format!(
                    "Workspace has only {} nodes — it may not be indexed yet. \
                     Run codegraph_reindex_workspace for full code intelligence \
                     (typically 10-50× more results).",
                    n
                ))
            } else {
                None
            }
        };

        // impact and search tools state their provenance and effective limits.
        let evidence = evidence_limits(name, &args).map(|limits| (args["provenance"].clone(), limits));
        // an invalid expected revision is rejected before any work
        let expected = if evidence.is_some() {
            crate::domain::evidence::expected_revision(&args)?
        } else {
            None
        };
        // the short form of the call tools, made from their full answer
        let relation = match name {
            "codegraph_get_callers" => Some("callers"),
            "codegraph_get_callees" => Some("callees"),
            _ => None,
        };
        let relation = if relation.is_some() && crate::domain::compact_calls::asked(&args)? { relation } else { None };
        let mut result = self.execute_tool_inner(name, args).await?;
        if let Some(relation) = relation {
            result = crate::domain::compact_calls::compact(&result, relation);
        }
        if let (Some((routed, limits)), Some(object)) = (evidence, result.as_object_mut()) {
            let mut provenance = crate::domain::evidence::provenance(&routed, limits);
            if let Some(expected) = &expected {
                provenance["revisionComparison"] = crate::domain::evidence::revision_comparison(expected, &routed);
            }
            if relation.is_some() {
                provenance = crate::domain::compact_calls::provenance(&provenance);
            }
            object.insert("evidenceProvenance".into(), provenance);
        }

        // Inject warning into response if present
        if let Some(warning) = degradation_warning {
            if let Some(obj) = result.as_object_mut() {
                obj.insert("warning".to_string(), serde_json::json!(warning));
            }
        }

        Ok(result)
    }

    /// one function per tool, grouped in the `execute_*` modules.
    async fn execute_tool_inner(&self, name: &str, args: Value) -> Result<Value, String> {
        match name {
            "codegraph_get_index_operation" => self.tool_get_index_operation(args).await,
            "codegraph_get_index_status" => self.tool_get_index_status().await,
            "codegraph_explore" => self.tool_explore(args).await,
            "codegraph_search_text" => self.tool_search_text(args).await,
            "codegraph_symbol_search" => self.tool_symbol_search(args).await,
            "codegraph_find_entry_points" => self.tool_find_entry_points(args).await,
            "codegraph_find_hot_paths" => self.tool_find_hot_paths(args).await,
            "codegraph_find_by_annotation" => self.tool_find_by_annotation(args).await,
            "codegraph_find_by_imports" => self.tool_find_by_imports(args).await,
            "codegraph_find_by_signature" => self.tool_find_by_signature(args).await,
            "codegraph_get_callers" => self.tool_get_callers(args).await,
            "codegraph_get_callees" => self.tool_get_callees(args).await,
            "codegraph_traverse_graph" => self.tool_traverse_graph(args).await,
            "codegraph_get_symbol_info" => self.tool_get_symbol_info(args).await,
            "codegraph_get_detailed_symbol" => self.tool_get_detailed_symbol(args).await,
            "codegraph_get_dependency_graph" => self.tool_get_dependency_graph(args).await,
            "codegraph_get_call_graph" => self.tool_get_call_graph(args).await,
            "codegraph_analyze_impact" => self.tool_analyze_impact(args).await,
            "codegraph_get_ai_context" => self.tool_get_ai_context(args).await,
            "codegraph_get_edit_context" => self.tool_get_edit_context(args).await,
            "codegraph_get_curated_context" => self.tool_get_curated_context(args).await,
            "codegraph_find_related_tests" => self.tool_find_related_tests(args).await,
            "codegraph_analyze_complexity" => self.tool_analyze_complexity(args).await,
            "codegraph_memory_search" => self.tool_memory_search(args).await,
            "codegraph_memory_stats" => self.tool_memory_stats().await,
            "codegraph_memory_store" => self.tool_memory_store(args).await,
            "codegraph_memory_get" => self.tool_memory_get(args).await,
            "codegraph_memory_context" => self.tool_memory_context(args).await,
            "codegraph_memory_invalidate" => self.tool_memory_invalidate(args).await,
            "codegraph_memory_list" => self.tool_memory_list(args).await,
            "codegraph_reindex_workspace" => self.tool_reindex_workspace(args).await,
            "codegraph_index_files" => self.tool_index_files(args).await,
            "codegraph_index_directory" => self.tool_index_directory(args).await,
            "codegraph_index_markdown" => self.tool_index_markdown(args).await,
            "codegraph_search_docs" => self.tool_search_docs(args).await,
            "codegraph_verify_design" | "codegraph_design_gaps" => self.tool_verify_design(name, args).await,
            "codegraph_generate_architecture_doc" => self.tool_generate_architecture_doc(args).await,
            "codegraph_pr_context" => self.tool_pr_context(args).await,
            "codegraph_list_doc_sources" => self.tool_list_doc_sources().await,
            "codegraph_remove_doc_source" => self.tool_remove_doc_source(args).await,
            "codegraph_find_circular_deps" => self.tool_find_circular_deps(args).await,
            "codegraph_find_implementors" => self.tool_find_implementors(args).await,
            "codegraph_get_module_summary" => self.tool_get_module_summary(args).await,
            "codegraph_find_dead_imports" => self.tool_find_dead_imports(args).await,
            "codegraph_search_by_pattern" => self.tool_search_by_pattern(args).await,
            "codegraph_search_by_error" => self.tool_search_by_error(args).await,
            other => {
                // Fall through to pro tool provider
                if let Some(future) =
                    self.pro_provider
                        .handle_tool(other, args.clone(), &self.backend)
                {
                    future.await
                } else {
                    Err(format!("Unknown tool: {}", other))
                }
            }
        }
    }

    /// Find a node at location with broader fallback, returning whether fallback was used.
    ///
    /// Strategy:
    /// 1. First try exact match (line within symbol's range)
    /// 2. If no exact match, find the closest symbol in the file (no distance limit)
    ///
    /// Returns (node_id, used_fallback) where used_fallback is true if not an exact match.
    async fn find_nearest_node_with_fallback(
        &self,
        uri: &str,
        line: u32,
    ) -> Option<(codegraph::NodeId, bool)> {
        let url = tower_lsp::lsp_types::Url::parse(uri).ok()?;
        let path = url.to_file_path().ok()?;
        let path_str = path.to_string_lossy().to_string();
        let graph = self.backend.graph.read().await;
        crate::domain::node_resolution::find_nearest_node(&graph, &path_str, line)
    }

    /// Build a memory node from parameters
    fn build_memory_node(
        &self,
        kind: &str,
        title: &str,
        content: &str,
        tags: &[String],
        args: &Value,
    ) -> Result<crate::memory::MemoryNode, String> {
        let mut builder = crate::memory::MemoryNodeBuilder::new()
            .title(title)
            .content(content);

        for tag in tags {
            builder = builder.tag(tag);
        }

        // Set kind-specific fields
        builder = match kind {
            "debug_context" => {
                let problem = args
                    .get("problem")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Unknown problem");
                let solution = args
                    .get("solution")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Unknown solution");
                builder.debug_context(problem, solution)
            }
            "architectural_decision" => {
                let decision = args
                    .get("decision")
                    .and_then(|v| v.as_str())
                    .unwrap_or(title);
                let rationale = args
                    .get("rationale")
                    .and_then(|v| v.as_str())
                    .unwrap_or(content);
                builder.architectural_decision(decision, rationale)
            }
            "known_issue" => {
                let description = args
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or(content);
                let severity = args
                    .get("severity")
                    .and_then(|v| v.as_str())
                    .unwrap_or("medium");
                let severity_enum = match severity {
                    "critical" => crate::memory::IssueSeverity::Critical,
                    "high" => crate::memory::IssueSeverity::High,
                    "low" => crate::memory::IssueSeverity::Low,
                    _ => crate::memory::IssueSeverity::Medium,
                };
                builder.known_issue(description, severity_enum)
            }
            "convention" => {
                let name = args.get("name").and_then(|v| v.as_str()).unwrap_or(title);
                let description = args
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or(content);
                builder.convention(name, description)
            }
            "project_context" => {
                let topic = args.get("topic").and_then(|v| v.as_str()).unwrap_or(title);
                let description = args
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or(content);
                builder.project_context(topic, description)
            }
            _ => {
                return Err(format!(
                    "Unknown memory kind: {}. Use: debug_context, architectural_decision, known_issue, convention, project_context",
                    kind
                ));
            }
        };

        builder
            .build()
            .map_err(|e| format!("Failed to build memory: {:?}", e))
    }

    /// Parse a string into a SymbolType
    fn parse_symbol_type(s: &str) -> Option<crate::ai_query::SymbolType> {
        match s.to_lowercase().as_str() {
            "function" | "method" => Some(crate::ai_query::SymbolType::Function),
            "class" | "struct" => Some(crate::ai_query::SymbolType::Class),
            "variable" | "constant" => Some(crate::ai_query::SymbolType::Variable),
            "module" | "namespace" => Some(crate::ai_query::SymbolType::Module),
            "interface" | "trait" => Some(crate::ai_query::SymbolType::Interface),
            "type" | "enum" => Some(crate::ai_query::SymbolType::Type),
            _ => None,
        }
    }

    /// Parse `kinds` filter from MCP args into MemoryKindFilter vec
    fn parse_kinds_filter(args: &serde_json::Value) -> Vec<crate::memory::MemoryKindFilter> {
        args.get("kinds")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .filter_map(Self::parse_kind_str)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Parse `tags` filter from MCP args
    fn parse_tags_filter(args: &serde_json::Value) -> Vec<String> {
        args.get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Parse a kind string into a MemoryKindFilter
    fn parse_kind_str(s: &str) -> Option<crate::memory::MemoryKindFilter> {
        match s {
            "debug_context" | "DebugContext" => Some(crate::memory::MemoryKindFilter::DebugContext),
            "architectural_decision" | "ArchitecturalDecision" => {
                Some(crate::memory::MemoryKindFilter::ArchitecturalDecision)
            }
            "known_issue" | "KnownIssue" => Some(crate::memory::MemoryKindFilter::KnownIssue),
            "convention" | "Convention" => Some(crate::memory::MemoryKindFilter::Convention),
            "project_context" | "ProjectContext" => {
                Some(crate::memory::MemoryKindFilter::ProjectContext)
            }
            _ => None,
        }
    }

    /// Check if a MemoryKindFilter matches a MemoryKind
    fn kind_matches_filter(
        filter: &crate::memory::MemoryKindFilter,
        kind: &crate::memory::MemoryKind,
    ) -> bool {
        matches!(
            (filter, kind),
            (
                crate::memory::MemoryKindFilter::ArchitecturalDecision,
                crate::memory::MemoryKind::ArchitecturalDecision { .. }
            ) | (
                crate::memory::MemoryKindFilter::DebugContext,
                crate::memory::MemoryKind::DebugContext { .. }
            ) | (
                crate::memory::MemoryKindFilter::KnownIssue,
                crate::memory::MemoryKind::KnownIssue { .. }
            ) | (
                crate::memory::MemoryKindFilter::Convention,
                crate::memory::MemoryKind::Convention { .. }
            ) | (
                crate::memory::MemoryKindFilter::ProjectContext,
                crate::memory::MemoryKind::ProjectContext { .. }
            )
        )
    }
}

/// Parse a string into a NodeId
fn parse_node_id(s: &str) -> Option<codegraph::NodeId> {
    // NodeId is u64 in codegraph
    s.parse::<codegraph::NodeId>().ok()
}

/// how many open sites an answer lists: a common name has thousands, and the answer is read by an assistant
/// with a limited context. The number of all of them stays in `unresolved_count`; `maxUnresolved` asks for more.
pub(super) const LISTED_SITES: usize = 20;

fn listed_sites(args: &Value) -> usize {
    match args.get("maxUnresolved").and_then(Value::as_u64) {
        Some(n) => n.min(500) as usize,
        // a window is asked for to read every site
        None if args.get("unresolvedOffset").is_some_and(Value::is_u64) => 500,
        None => LISTED_SITES,
    }
}

/// `answer` with its open sites cut to the number listed, and how many are listed out of how many.
pub(super) fn bounded_sites(mut answer: Value, args: &Value) -> Value {
    let limit = listed_sites(args);
    if let Some(sites) = answer.get_mut("unresolved_call_sites").and_then(Value::as_array_mut).filter(|sites| sites.len() > limit) {
        sites.truncate(limit);
        answer["unresolved_returned"] = serde_json::json!(limit);
    }
    answer
}

/// effective limits of the impact and search tools that carry `evidenceProvenance`
/// (None for every other tool).
fn evidence_limits(name: &str, args: &Value) -> Option<Value> {
    let number = |key: &str, default: u64| args.get(key).and_then(Value::as_u64).unwrap_or(default);
    Some(match name {
        "codegraph_get_callers" => serde_json::json!({
            "depth": number("depth", 1), "maxRelations": 2000, "maxUnresolvedSites": listed_sites(args)}),
        "codegraph_get_callees" => serde_json::json!({
            "depth": number("depth", 1), "maxRelations": 2000, "maxUnresolvedSites": listed_sites(args),
            "unresolvedOffset": args.get("unresolvedOffset").cloned().unwrap_or(serde_json::Value::Null)}),
        "codegraph_analyze_impact" => serde_json::json!({
            "directDepth": 1, "indirectDepth": 3, "maxIndirect": 2000,
            "maxUnresolvedCandidates": number("limit", 50).min(500), "unresolvedCandidatesOffset": number("offset", 0),
            "maxUnverified": number("unverifiedLimit", 2000).min(2000), "unverifiedOffset": number("unverifiedOffset", 0),
            "riskCallersDepth": 3}),
        "codegraph_find_related_tests" => serde_json::json!({"callDepth": 3, "limit": number("limit", 10), "maxUnresolvedSites": listed_sites(args)}),
        "codegraph_symbol_search" => serde_json::json!({"limit": number("limit", 20)}),
        "codegraph_search_by_pattern" => serde_json::json!({
            "limit": number("limit", 50), "bodyPrefixChars": codegraph_parser_api::BODY_PREFIX_MAX_CHARS}),
        "codegraph_search_text" => serde_json::json!({
            "maxResults": number("maxResults", 100), "offset": number("offset", 0), "timeoutMs": number("timeoutMs", 5000)}),
        _ => return None,
    })
}

/// `recomputeEmbeddings` (optional, boolean, only with `force`) asks for every embedding to be
/// computed again instead of reusing the verified persistent cache.
pub(crate) fn recompute_embeddings(args: &Value, force: bool) -> Result<bool, &'static str> {
    match args.get("recomputeEmbeddings") {
        None => Ok(false),
        Some(Value::Bool(false)) => Ok(false),
        Some(Value::Bool(true)) if force => Ok(true),
        _ => Err("INDEX_ARGUMENT_INVALID"),
    }
}

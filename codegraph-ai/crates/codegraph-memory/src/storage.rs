// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds a read-only RocksDB open and a remote PostgreSQL-backed
//   store with version tracking and refresh, plus tests.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! RocksDB storage with HNSW indexing
//!
//! Persistent storage for memories using RocksDB with LZ4 compression.
//! Uses instant-distance HNSW for O(log n) semantic search.

use dashmap::DashMap;
use instant_distance::{Builder, HnswMap, Point, Search};
use parking_lot::RwLock;
use rocksdb::{IteratorMode, Options, DB};
use std::path::Path;
use std::sync::Arc;

use crate::embedding::VectorEngine;
use crate::error::Result;
use crate::node::MemoryNode;

/// HNSW point wrapper for semantic search
#[derive(Clone)]
struct MemoryPoint {
    id: String,
    vector: Vec<f32>,
}

impl Point for MemoryPoint {
    fn distance(&self, other: &Self) -> f32 {
        // Cosine distance = 1 - similarity (HNSW finds minimum)
        1.0 - cosine_similarity(&self.vector, &other.vector)
    }
}

/// HNSW index wrapper
struct HnswIndex {
    hnsw: HnswMap<MemoryPoint, MemoryPoint>,
}

/// RocksDB-based memory store with HNSW indexing
pub struct MemoryStore {
    read_only: bool,
    /// Local RocksDB store, or `None` with the remote store.
    db: Option<Arc<DB>>,
    /// Manager memory service (PostgreSQL + pgvector), single owner of the writes.
    remote: Option<crate::remote_store::RemoteClient>,
    /// version of the memory space the caches reflect (remote store only).
    loaded_version: std::sync::atomic::AtomicU64,
    memory_cache: Arc<DashMap<String, MemoryNode>>,
    vector_cache: Arc<DashMap<String, Vec<f32>>>,
    hnsw_index: Arc<RwLock<Option<HnswIndex>>>,
    hnsw_points: Arc<RwLock<Vec<MemoryPoint>>>,
    engine: Arc<VectorEngine>,
}

impl MemoryStore {
    /// Query snapshot: no migrations, creation, WAL or mutable version marker.
    pub fn open_read_only(path: impl AsRef<Path>, engine: Arc<VectorEngine>) -> Result<Self> {
        let db = DB::open_for_read_only(&Options::default(), path.as_ref(), false)?;
        let store = Self {
            read_only: true,
            db: Some(Arc::new(db)), remote: None, loaded_version: Default::default(), memory_cache: Arc::new(DashMap::new()), vector_cache: Arc::new(DashMap::new()),
            hnsw_index: Arc::new(RwLock::new(None)), hnsw_points: Arc::new(RwLock::new(Vec::new())), engine,
        };
        store.load_cache()?;
        Ok(store)
    }

    /// Create a new MemoryStore at the given path
    pub fn new(path: impl AsRef<Path>, engine: Arc<VectorEngine>) -> Result<Self> {
        let path = path.as_ref();
        std::fs::create_dir_all(path)?;

        // Run migration if needed before opening database
        crate::migration::migrate_if_needed(path)?;

        let mut opts = Options::default();
        opts.create_if_missing(true);
        opts.set_max_background_jobs(2);
        opts.set_bytes_per_sync(1048576); // 1MB
        opts.set_compression_type(rocksdb::DBCompressionType::Lz4);
        // Ensure WAL is synced for durability across on-demand open/close cycles
        opts.set_wal_dir(path);
        opts.set_manual_wal_flush(false);
        // Limit info log file accumulation (DB opens/closes per operation create LOG.old files)
        opts.set_keep_log_file_num(1);
        opts.set_recycle_log_file_num(1);
        opts.set_log_level(rocksdb::LogLevel::Error);

        let db = DB::open(&opts, path)?;

        // Set version key to current version to prevent migration on new data
        // Migration code expects v1 = JSON, but we now use JSON in v3+ too
        const DB_VERSION_KEY: &[u8] = b"_db_version";
        const CURRENT_VERSION: u32 = 5; // v5 = Jina Code V2 768d vectors
        if db.get(DB_VERSION_KEY)?.is_none() {
            db.put(DB_VERSION_KEY, CURRENT_VERSION.to_le_bytes())?;
            db.flush()?;
            log::info!("Initialized database with version {}", CURRENT_VERSION);
        }

        log::info!("MemoryStore opened at: {}", path.display());

        let store = Self {
            read_only: false,
            db: Some(Arc::new(db)),
            remote: None,
            loaded_version: Default::default(),
            memory_cache: Arc::new(DashMap::new()),
            vector_cache: Arc::new(DashMap::new()),
            hnsw_index: Arc::new(RwLock::new(None)),
            hnsw_points: Arc::new(RwLock::new(Vec::new())),
            engine,
        };

        store.load_cache()?;
        Ok(store)
    }

    /// memories of one space on the manager's memory service (PostgreSQL with
    /// pgvector). Caches, BM25 inputs and the fusion stay as with RocksDB; semantic candidates come from the
    /// service's exact cosine search.
    pub fn remote(config: &crate::remote_store::RemoteConfig, engine: Arc<VectorEngine>) -> Result<Self> {
        let store = Self {
            read_only: false,
            db: None,
            remote: Some(crate::remote_store::RemoteClient::new(config)),
            loaded_version: Default::default(),
            memory_cache: Arc::new(DashMap::new()),
            vector_cache: Arc::new(DashMap::new()),
            hnsw_index: Arc::new(RwLock::new(None)),
            hnsw_points: Arc::new(RwLock::new(Vec::new())),
            engine,
        };
        store.load_cache()?;
        Ok(store)
    }

    /// The vector profile of this engine: vectors of another model are never compared with ours.
    fn profile(&self) -> String {
        self.engine
            .profile_digest()
            .map(str::to_owned)
            .unwrap_or_else(|| self.engine.model_name().to_owned())
    }

    fn rocks(&self) -> &DB {
        self.db.as_deref().expect("local store")
    }

    /// Remote load: current memories into the cache, vectors of our profile; missing or invalid vectors
    /// are embedded again and written back, as the local store does after a migration.
    fn load_remote(&self, remote: &crate::remote_store::RemoteClient) -> Result<()> {
        let profile = self.profile();
        let listed = remote.list(Some(&profile))?;
        let vectors: std::collections::HashMap<String, Vec<f32>> = listed
            .vectors
            .into_iter()
            .filter(|v| v.embedding.len() == self.engine.dimension())
            .map(|v| (v.memory_id, v.embedding))
            .collect();
        let mut points = Vec::new();
        let mut points_rewritten = false;
        for item in listed.memories {
            match serde_json::from_value::<MemoryNode>(item.body.clone()) {
                Ok(memory) if memory.temporal.is_current() => {
                    let id = item.memory_id;
                    let vector = match vectors.get(&id) {
                        Some(vector) => Some(vector.clone()),
                        None => match self.engine.embed(&memory.searchable_text()) {
                            Ok(vector) => {
                                remote.put(&id, &item.body, Some((&profile, &vector)))?;
                                points_rewritten = true;
                                Some(vector)
                            }
                            Err(e) => {
                                log::warn!("Failed to re-embed memory {}: {}", &id[..8.min(id.len())], e);
                                None
                            }
                        },
                    };
                    if let Some(vector) = vector {
                        self.vector_cache.insert(id.clone(), vector.clone());
                        points.push(MemoryPoint { id: id.clone(), vector });
                    }
                    self.memory_cache.insert(id, memory);
                }
                Ok(_) => {}
                Err(e) => log::warn!("Failed to deserialize memory {}: {}. Skipping.", item.memory_id, e),
            }
        }
        // re-embedded vectors written above bumped the version: read it after them
        self.loaded_version.store(if points_rewritten { remote.version()? } else { listed.version }, std::sync::atomic::Ordering::Release);
        log::info!("load_remote: {} memories, version {}", self.memory_cache.len(), listed.version);
        if !points.is_empty() {
            self.rebuild_hnsw_index(points)?;
        }
        Ok(())
    }

    /// Every stored memory (current and invalidated) from the backing store.
    fn stored_memories(&self) -> Vec<MemoryNode> {
        if let Some(remote) = &self.remote {
            return match remote.list(Some(&self.profile())) {
                Ok(listed) => listed
                    .memories
                    .into_iter()
                    .filter_map(|m| serde_json::from_value::<MemoryNode>(m.body).ok())
                    .collect(),
                Err(e) => {
                    log::warn!("Memory service unavailable ({e}); using the cached current memories");
                    self.memory_cache.iter().map(|e| e.value().clone()).collect()
                }
            };
        }
        let mut memories = Vec::new();
        for (key, value) in self.rocks().iterator(rocksdb::IteratorMode::Start).flatten() {
            if let Ok(key_str) = std::str::from_utf8(&key) {
                if key_str.starts_with("mem:") {
                    if let Ok(memory) = serde_json::from_slice::<MemoryNode>(&value) {
                        memories.push(memory);
                    }
                }
            }
        }
        memories
    }

    /// Load existing memories into cache on startup
    fn load_cache(&self) -> Result<()> {
        if let Some(remote) = &self.remote {
            return self.load_remote(remote);
        }
        let mut count = 0;
        let mut skipped = 0;
        let mut total_keys = 0;
        let mut points = Vec::new();
        let iter = self.rocks().iterator(IteratorMode::Start);
        log::debug!("load_cache: starting iteration over RocksDB keys");

        for item in iter {
            let (key, value) = item?;
            let key_str = String::from_utf8_lossy(&key);
            total_keys += 1;
            log::debug!(
                "load_cache: found key '{}' ({} bytes)",
                key_str,
                value.len()
            );

            if key_str.starts_with("mem:") {
                let id = key_str.strip_prefix("mem:").unwrap().to_string();

                // Gracefully handle deserialization errors
                match serde_json::from_slice::<MemoryNode>(&value) {
                    Ok(memory) => {
                        if memory.temporal.is_current() {
                            self.memory_cache.insert(id.clone(), memory);

                            // Load vector
                            if let Ok(Some(vec_bytes)) =
                                self.rocks().get(format!("vec:{}", id).as_bytes())
                            {
                                if let Ok(vector) = bincode::deserialize::<Vec<f32>>(&vec_bytes) {
                                    if self.read_only && (vector.len() != self.engine.dimension()
                                        || vector.iter().any(|value| !value.is_finite())
                                        || vector.iter().all(|value| *value == 0.0)) {
                                        return Err(crate::error::MemoryError::Other("INDEX_NOT_READY".to_owned()));
                                    }
                                    self.vector_cache.insert(id.clone(), vector.clone());
                                    points.push(MemoryPoint { id, vector });
                                }
                            }

                            count += 1;
                        }
                    }
                    Err(e) => {
                        log::warn!("Failed to deserialize memory {}: {}. Skipping.", id, e);
                        skipped += 1;
                    }
                }
            }
        }

        log::info!(
            "load_cache complete: {} total keys, {} memories loaded, {} skipped",
            total_keys,
            count,
            skipped
        );

        // Re-embed memories that have no vectors (e.g. after v3→v4 migration)
        let missing_vectors: Vec<(String, String)> = self
            .memory_cache
            .iter()
            .filter(|entry| !self.vector_cache.contains_key(entry.key()))
            .map(|entry| (entry.key().clone(), entry.value().searchable_text()))
            .collect();

        if self.read_only && !missing_vectors.is_empty() {
            return Err(crate::error::MemoryError::Other("INDEX_NOT_READY".to_owned()));
        }

        if !missing_vectors.is_empty() {
            log::info!(
                "Re-embedding {} memories with missing vectors...",
                missing_vectors.len()
            );
            for (id, text) in &missing_vectors {
                match self.engine.embed(text) {
                    Ok(vector) => {
                        // Persist to RocksDB
                        let vec_key = format!("vec:{}", id);
                        if let Ok(bytes) = bincode::serialize(&vector) {
                            let _ = self.rocks().put(vec_key.as_bytes(), bytes);
                        }
                        self.vector_cache.insert(id.clone(), vector.clone());
                        points.push(MemoryPoint {
                            id: id.clone(),
                            vector,
                        });
                    }
                    Err(e) => {
                        log::warn!(
                            "Failed to re-embed memory {}: {}",
                            &id[..8.min(id.len())],
                            e
                        );
                    }
                }
            }
            if !missing_vectors.is_empty() {
                let _ = self.rocks().flush();
                log::info!(
                    "Re-embedding complete: {}/{} vectors generated",
                    points.len(),
                    missing_vectors.len()
                );
            }
        }

        if !points.is_empty() {
            self.rebuild_hnsw_index(points)?;
        }

        Ok(())
    }

    /// Store a memory with embedding
    pub async fn put(&self, mut node: MemoryNode) -> Result<String> {
        let id = node.id.to_string();

        // Generate embedding if not present
        let new_vector = if node.embedding.is_none() {
            let text = node.searchable_text();
            let vector = self.engine.embed(&text)?;
            node.embedding = Some(vector.clone());
            Some(vector)
        } else {
            None
        };

        if let Some(remote) = &self.remote {
            // the memory service commits first; caches change only after it succeeded
            let profile = self.profile();
            let vector = new_vector.clone().or_else(|| self.vector_cache.get(&id).map(|v| v.clone()));
            let version = remote.put(&id, &serde_json::to_value(&node)?, vector.as_deref().map(|v| (profile.as_str(), v)))?;
            self.advance_version(version);
        } else if let Some(vector) = &new_vector {
            // Persist vector
            let vec_key = format!("vec:{}", id);
            self.rocks()
                .put(vec_key.as_bytes(), bincode::serialize(vector)?)?;
        }

        if let Some(vector) = new_vector {
            self.vector_cache.insert(id.clone(), vector.clone());

            // Update HNSW
            let mut points = self.hnsw_points.write();
            points.push(MemoryPoint {
                id: id.clone(),
                vector,
            });
            let all_points = points.clone();
            drop(points);
            self.rebuild_hnsw_index(all_points)?;
        }

        if self.remote.is_some() {
            self.memory_cache.insert(id.clone(), node);
            return Ok(id);
        }

        // Persist memory using JSON (human-readable and schema-flexible)
        let mem_key = format!("mem:{}", id);
        self.rocks()
            .put(mem_key.as_bytes(), serde_json::to_vec(&node)?)?;
        self.memory_cache.insert(id.clone(), node);

        // Flush memtable to SST files and sync WAL for immediate visibility and durability
        self.rocks().flush()?;
        self.rocks().flush_wal(true)?;
        Ok(id)
    }

    /// after one of our writes the service version is exactly one more than ours; any
    /// other value means another writer changed the space, so the cache stays marked stale.
    fn advance_version(&self, version: u64) {
        use std::sync::atomic::Ordering;
        let _ = self.loaded_version.compare_exchange(version.saturating_sub(1), version, Ordering::AcqRel, Ordering::Acquire);
    }

    /// reload the caches when the memory space changed elsewhere since our load.
    /// Returns whether a reload happened; a no-op for the local store.
    pub fn refresh_if_stale(&self) -> Result<bool> {
        use std::sync::atomic::Ordering;
        let Some(remote) = &self.remote else { return Ok(false) };
        if remote.version()? == self.loaded_version.load(Ordering::Acquire) {
            return Ok(false);
        }
        self.memory_cache.clear();
        self.vector_cache.clear();
        *self.hnsw_index.write() = None;
        self.hnsw_points.write().clear();
        self.load_remote(remote)?;
        Ok(true)
    }

    /// The memory space version the caches reflect (remote store), for verification.
    pub fn loaded_version(&self) -> Option<u64> {
        self.remote.as_ref().map(|_| self.loaded_version.load(std::sync::atomic::Ordering::Acquire))
    }

    /// Get a memory by ID
    pub fn get(&self, id: &str) -> Option<MemoryNode> {
        eprintln!("[MemoryStore::get] Looking for id: {}", id);

        // First check cache
        if let Some(cached) = self.memory_cache.get(id) {
            eprintln!("[MemoryStore::get] Found in cache");
            return Some(cached.clone());
        }

        if self.remote.is_some() {
            // the cache holds every current memory of the space (loaded at open, written through)
            return None;
        }
        eprintln!("[MemoryStore::get] Not in cache, checking DB...");
        // If not in cache, try to load from DB directly
        let mem_key = format!("mem:{}", id);
        match self.rocks().get(mem_key.as_bytes()) {
            Ok(Some(value)) => {
                eprintln!("[MemoryStore::get] Found in DB, {} bytes", value.len());
                match serde_json::from_slice::<MemoryNode>(&value) {
                    Ok(memory) => {
                        eprintln!(
                            "[MemoryStore::get] Deserialized successfully, is_current: {}",
                            memory.temporal.is_current()
                        );
                        if memory.temporal.is_current() {
                            // Cache it for future use
                            self.memory_cache.insert(id.to_string(), memory.clone());
                            return Some(memory);
                        } else {
                            eprintln!("[MemoryStore::get] Memory is invalidated");
                        }
                    }
                    Err(e) => {
                        eprintln!("[MemoryStore::get] Deserialization error: {:?}", e);
                    }
                }
            }
            Ok(None) => {
                eprintln!("[MemoryStore::get] Key not found in DB");
            }
            Err(e) => {
                eprintln!("[MemoryStore::get] DB get error: {:?}", e);
            }
        }

        eprintln!("[MemoryStore::get] Returning None");
        None
    }

    /// Find memories linked to a specific code node
    pub fn find_by_code_node(&self, code_node_id: &str) -> Vec<MemoryNode> {
        self.memory_cache
            .iter()
            .filter(|entry| {
                entry
                    .value()
                    .code_links
                    .iter()
                    .any(|l| l.node_id == code_node_id)
            })
            .map(|e| e.value().clone())
            .collect()
    }

    /// Find memories with a specific tag
    pub fn find_by_tag(&self, tag: &str) -> Vec<MemoryNode> {
        self.memory_cache
            .iter()
            .filter(|entry| entry.value().tags.contains(&tag.to_string()))
            .map(|e| e.value().clone())
            .collect()
    }

    /// Invalidate a memory
    pub fn invalidate(&self, id: &str, _reason: &str) -> Result<()> {
        if let Some(mut entry) = self.memory_cache.get_mut(id) {
            if let Some(remote) = &self.remote {
                // the cached entry changes only after the service committed
                let mut invalidated = entry.clone();
                invalidated.temporal.invalidate();
                let version = remote.put(id, &serde_json::to_value(&invalidated)?, None)?;
                self.advance_version(version);
                *entry = invalidated;
                return Ok(());
            }
            entry.temporal.invalidate();
            let mem_key = format!("mem:{}", id);
            self.rocks()
                .put(mem_key.as_bytes(), serde_json::to_vec(&*entry)?)?;
            // Flush memtable to SST files and sync WAL for immediate visibility and durability
            self.rocks().flush()?;
            self.rocks().flush_wal(true)?;
        }
        Ok(())
    }

    /// Delete a memory permanently
    pub fn delete(&self, id: &str) -> Result<bool> {
        if let Some(remote) = &self.remote {
            // the service deletes first; caches change only after it succeeded
            let (_, version) = remote.delete(id)?;
            self.advance_version(version);
        }
        let removed = self.memory_cache.remove(id).is_some();
        self.vector_cache.remove(id);

        if self.remote.is_none() {
            let mem_key = format!("mem:{}", id);
            let vec_key = format!("vec:{}", id);
            self.rocks().delete(mem_key.as_bytes())?;
            self.rocks().delete(vec_key.as_bytes())?;
            // Flush memtable to SST files and sync WAL for immediate visibility and durability
            self.rocks().flush()?;
            self.rocks().flush_wal(true)?;
        }

        // Rebuild HNSW without this point
        let mut points = self.hnsw_points.write();
        points.retain(|p| p.id != id);
        let all_points = points.clone();
        drop(points);
        self.rebuild_hnsw_index(all_points)?;

        Ok(removed)
    }

    /// Get all current (non-invalidated) memories
    pub fn get_all_current(&self) -> Vec<MemoryNode> {
        self.get_all_memories(true)
    }

    /// Get all memories, optionally including invalidated ones
    pub fn get_all_memories(&self, current_only: bool) -> Vec<MemoryNode> {
        self.stored_memories()
            .into_iter()
            .filter(|memory| !current_only || memory.temporal.is_current())
            .collect()
    }

    /// Semantic search using HNSW
    pub fn semantic_search(&self, query_vector: &[f32], limit: usize) -> Vec<(String, f32)> {
        if let Some(remote) = &self.remote {
            // exact cosine top-k from pgvector; the local exact search over the cached vectors is the
            // same computation when the service cannot answer
            return match remote.search(&self.profile(), query_vector, limit) {
                Ok(results) => results,
                Err(e) => {
                    log::warn!("Memory semantic search unavailable ({e}); exact local search");
                    self.linear_search(query_vector, limit)
                }
            };
        }
        let index_guard = self.hnsw_index.read();
        let index = match index_guard.as_ref() {
            Some(idx) => idx,
            None => return self.linear_search(query_vector, limit),
        };

        let query_point = MemoryPoint {
            id: "query".to_string(),
            vector: query_vector.to_vec(),
        };

        let mut search = Search::default();
        let points = self.hnsw_points.read();
        let mut results = Vec::new();

        for candidate in index.hnsw.search(&query_point, &mut search) {
            let point = &points[candidate.pid.into_inner() as usize];
            let similarity = cosine_similarity(query_vector, &point.vector);
            results.push((point.id.clone(), similarity));

            if results.len() >= limit {
                break;
            }
        }

        results
    }

    /// Linear search fallback
    fn linear_search(&self, query_vector: &[f32], limit: usize) -> Vec<(String, f32)> {
        let mut results: Vec<(String, f32)> = self
            .vector_cache
            .iter()
            .map(|entry| {
                let similarity = cosine_similarity(query_vector, entry.value());
                (entry.key().clone(), similarity)
            })
            .collect();

        // equal scores by identifier
        results.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
        results.truncate(limit);
        results
    }

    /// Rebuild HNSW index
    fn rebuild_hnsw_index(&self, points: Vec<MemoryPoint>) -> Result<()> {
        if points.is_empty() {
            *self.hnsw_index.write() = None;
            *self.hnsw_points.write() = Vec::new();
            return Ok(());
        }

        let hnsw = Builder::default()
            .ef_construction(100)
            // the layers of the points are not drawn again at every start
            .seed(427)
            .build(points.clone(), points.clone());

        *self.hnsw_points.write() = points;
        *self.hnsw_index.write() = Some(HnswIndex { hnsw });

        Ok(())
    }

    /// Get store statistics
    pub fn stats(&self) -> serde_json::Value {
        use std::collections::BTreeMap;

        let mut by_kind: BTreeMap<String, i32> = BTreeMap::new();
        let mut by_tag: BTreeMap<String, i32> = BTreeMap::new();
        let mut current_count = 0;
        let mut invalidated_count = 0;

        // Every stored memory (RocksDB or the memory service)
        for memory in self.stored_memories() {
            if memory.temporal.is_current() {
                current_count += 1;

                // Count by kind
                let kind_str = memory.kind.discriminant_name().to_string();
                *by_kind.entry(kind_str).or_insert(0) += 1;

                // Count by tag
                for tag in &memory.tags {
                    *by_tag.entry(tag.clone()).or_insert(0) += 1;
                }
            } else {
                invalidated_count += 1;
            }
        }

        let total = current_count + invalidated_count;

        serde_json::json!({
            "totalMemories": total,
            "currentMemories": current_count,
            "invalidatedMemories": invalidated_count,
            "byKind": by_kind,
            "byTag": by_tag,
            // where the memories live and what the caches reflect
            "source": if self.remote.is_some() { "memory_service" } else { "rocksdb" },
            "loadedVersion": self.loaded_version(),
            "cachedCurrentMemories": self.memory_cache.len(),
            "cachedVectors": self.vector_cache.len(),
            "vectorProfile": self.profile(),
        })
    }

    /// Get the vector engine reference
    pub fn engine(&self) -> &Arc<VectorEngine> {
        &self.engine
    }
}

/// Calculate cosine similarity between two vectors
fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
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

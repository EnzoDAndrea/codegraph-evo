// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! content-addressed cache, independent of graph NodeIds.
use codegraph::{NamespacedBackend, RocksDBBackend, StorageBackend};
use codegraph::storage::BatchOperation;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub(super) const PREFIX: &[u8] = b"embcache:v1:";
pub(super) const PROFILE_KEY: &[u8] = b"embedding_completed_profile";
const LIVE_KEY: &[u8] = b"embedding_cache_live_keys";
const SCHEMA_KEY: &[u8] = b"embedding_cache_schema";

pub(super) fn digest(parts: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    format!("{:x}", hash.finalize())
}

pub(super) fn valid(vector: &[f32], dimension: usize) -> bool {
    vector.len() == dimension && vector.iter().all(|v| v.is_finite())
        && vector.iter().any(|v| *v != 0.0)
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Entry {
    schema: u8,
    profile: String,
    pub(super) input: String,
    vector_digest: String,
    pub vector: Vec<f32>,
}
impl Entry {
    pub fn new(profile: &str, input: &str, vector: Vec<f32>) -> Self {
        let bytes: Vec<_> = vector.iter().flat_map(|v| v.to_le_bytes()).collect();
        Self { schema: 1, profile: profile.into(), input: input.into(),
            vector_digest: digest(&[&bytes]), vector }
    }
    pub fn key(profile: &str, input: &str) -> Vec<u8> {
        format!("embcache:v1:{}", digest(&[profile.as_bytes(), input.as_bytes()])).into_bytes()
    }
    pub fn verified(&self, key: &[u8], profile: &str, dimension: usize) -> bool {
        let bytes: Vec<_> = self.vector.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.schema == 1 && self.profile == profile && Self::key(profile, &self.input) == key
            && valid(&self.vector, dimension) && digest(&[&bytes]) == self.vector_digest
    }
}

fn open(slug: &str) -> Result<NamespacedBackend, String> {
    let path = if let Some(path) = std::env::var_os("CODEGRAPH_EMBEDDING_CACHE_DB") { std::path::PathBuf::from(path) }
        else { crate::memory::shared_graph_db_path().map_err(|e| e.to_string())? };
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    Ok(NamespacedBackend::new(Box::new(crate::shared_store::writer(&path)?), slug))
}

pub(super) fn complete_shared_plan(slug: &str, keep: &HashSet<Vec<u8>>) -> Result<(), String> {
    if std::env::var_os("CODEGRAPH_EMBEDDING_CACHE_DB").is_none() { return Ok(()); }
    let mut backend = open(slug)?;
    let batch = prune_batch(&backend, keep)?;
    backend.write_batch(batch).map_err(|e| e.to_string())?;
    backend.flush().map_err(|e| e.to_string())
}

fn check_schema(backend: &dyn StorageBackend) -> Result<(), String> {
    match backend.get(SCHEMA_KEY).map_err(|e| e.to_string())? {
        None => Ok(()), // v0: never infer metadata for legacy vec: entries.
        Some(value) if value == b"1" => Ok(()),
        _ => Err("Unsupported embedding cache schema".into()),
    }
}

pub(super) fn load(slug: &str, profile: &str, dimension: usize) -> Result<HashMap<Vec<u8>, Entry>, String> {
    let backend = open(slug)?;
    check_schema(&backend)?;
    let mut entries = HashMap::new();
    // A missing marker is legacy; partial/malformed entries must not become hits.
    if backend.get(SCHEMA_KEY).map_err(|e| e.to_string())?.is_none() {
        drop(backend);
        if std::env::var_os("CODEGRAPH_EMBEDDING_CACHE_DB").is_some() {
            let path = crate::memory::shared_graph_db_path().map_err(|e| e.to_string())?;
            if path.exists() {
                let legacy = NamespacedBackend::new(Box::new(RocksDBBackend::open_read_only(path).map_err(|e| e.to_string())?), slug);
                check_schema(&legacy)?;
                if legacy.get(SCHEMA_KEY).map_err(|e| e.to_string())?.as_deref() == Some(b"1") {
                    legacy.visit_prefix(PREFIX, &mut |key, bytes| {
                        if let Ok(entry) = serde_json::from_slice::<Entry>(bytes) {
                            if entry.verified(key, profile, dimension) { entries.insert(key.to_vec(), entry); }
                        }
                    }).map_err(|e| e.to_string())?;
                }
                drop(legacy);
                if !entries.is_empty() {
                    let mut batch = Vec::with_capacity(256);
                    for (key, entry) in &entries {
                        batch.push((key.clone(), entry.clone()));
                        if batch.len() == 256 { persist(slug, &batch)?; batch.clear(); }
                    }
                    if !batch.is_empty() { persist(slug, &batch)?; }
                    complete_shared_plan(slug, &entries.keys().cloned().collect())?;
                }
            }
        }
        return Ok(entries);
    }
    backend.visit_prefix(PREFIX, &mut |key, bytes| {
        if let Ok(entry) = serde_json::from_slice::<Entry>(bytes) {
            if entry.verified(key, profile, dimension) { entries.insert(key.to_vec(), entry); }
        }
    }).map_err(|e| e.to_string())?;
    Ok(entries)
}

pub(super) fn persist(slug: &str, entries: &[(Vec<u8>, Entry)]) -> Result<(), String> {
    let mut backend = open(slug)?;
    check_schema(&backend)?;
    let mut batch = vec![BatchOperation::Put { key: SCHEMA_KEY.to_vec(), value: b"1".to_vec() }];
    for (key, entry) in entries {
        batch.push(BatchOperation::Put { key: key.clone(), value: serde_json::to_vec(entry).map_err(|e| e.to_string())? });
    }
    backend.write_batch(batch).map_err(|e| e.to_string())?;
    backend.flush().map_err(|e| e.to_string())?;
    Ok(())
}

/// Append GC to the active-vector completion batch; no cache growth across plans.
pub(super) fn prune_batch(backend: &dyn StorageBackend, keep: &HashSet<Vec<u8>>) -> Result<Vec<BatchOperation>, String> {
    check_schema(backend)?;
    let mut operations = vec![BatchOperation::Put { key: LIVE_KEY.to_vec(),
        value: serde_json::to_vec(keep).map_err(|e| e.to_string())? }];
    backend.visit_prefix(PREFIX, &mut |key, _| {
        if !keep.contains(key) { operations.push(BatchOperation::Delete { key: key.to_vec() }); }
    }).map_err(|e| e.to_string())?;
    Ok(operations)
}


pub(super) fn invalidate(slug: &str) -> Result<(), String> {
    let mut backend = open(slug)?;
    let batch = prune_batch(&backend, &HashSet::new())?;
    backend.write_batch(batch).map_err(|e| e.to_string())?;
    backend.flush().map_err(|e| e.to_string())
}

/// Reuse verified payloads during the traversal already required for pruning.
/// Keep the published baseline alive until the new generation is acknowledged.
pub(super) fn begin_plan(
    slug: &str,
    current: &HashSet<Vec<u8>>,
    reuse: Option<(&str, usize)>,
    accept: impl FnMut(Entry),
) -> Result<(), String> {
    let mut backend = open(slug)?;
    check_schema(&backend)?;
    if let Some((profile, dimension)) = reuse {
        if backend.get(SCHEMA_KEY).map_err(|e| e.to_string())?.is_none() {
            // One-time migration of the old per-generation proof store.
            drop(backend);
            drop(load(slug, profile, dimension)?);
            backend = open(slug)?;
        }
    }
    scan_plan(&mut backend, current, reuse, accept)
}

fn scan_plan(
    backend: &mut dyn StorageBackend,
    current: &HashSet<Vec<u8>>,
    reuse: Option<(&str, usize)>,
    mut accept: impl FnMut(Entry),
) -> Result<(), String> {
    let reuse = match backend.get(SCHEMA_KEY).map_err(|e| e.to_string())?.as_deref() {
        Some(b"1") => reuse,
        None => None,
        _ => return Err("Unsupported embedding cache schema".into()),
    };
    let live: HashSet<Vec<u8>> = backend.get(LIVE_KEY).map_err(|e| e.to_string())?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
        .transpose()?.unwrap_or_default();
    let mut deletes = Vec::new();
    backend.visit_prefix(PREFIX, &mut |key, bytes| {
        if !current.contains(key) {
            if !live.contains(key) {
                deletes.push(BatchOperation::Delete { key: key.to_vec() });
            }
            return;
        }
        let Some((profile, dimension)) = reuse else { return };
        if let Ok(entry) = serde_json::from_slice::<Entry>(bytes) {
            if entry.verified(key, profile, dimension) {
                accept(entry);
            }
        }
    }).map_err(|e| e.to_string())?;
    if !deletes.is_empty() {
        backend.write_batch(deletes).map_err(|e| e.to_string())?;
        backend.flush().map_err(|e| e.to_string())?;
    }
    Ok(())
}

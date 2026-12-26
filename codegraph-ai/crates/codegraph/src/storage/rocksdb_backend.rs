// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds shared_count, a read-only open, and streaming visit_prefix
//   and write_stream, with scan_prefix and batch writes built on them.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! RocksDB storage backend for production use.
//!
//! This backend provides crash-safe, persistent storage with write-ahead logging.
//! All writes are durable immediately (no deferred writes).

use super::{BatchOperation, KeyValue, StorageBackend};
use crate::error::{GraphError, Result};
use rocksdb::{Options, WriteBatch, DB};
use std::path::Path;
use std::sync::Arc;

/// RocksDB-backed persistent storage.
///
/// This is the production storage backend. It provides:
/// - Crash-safe writes with WAL
/// - Atomic batch operations
/// - Efficient prefix scans
/// - Durability guarantees
#[derive(Clone)]
pub struct RocksDBBackend {
    db: Arc<DB>,
}

impl RocksDBBackend {
    /// (CodeGraph Manager): how many clones share this open database; a shared
    /// handle registry releases it when only its own reference is left.
    pub fn shared_count(&self) -> usize {
        Arc::strong_count(&self.db)
    }

    /// Immutable query generation: never create, recover, or lock the writer DB.
    pub fn open_read_only<P: AsRef<Path>>(path: P) -> Result<Self> {
        let mut opts = Options::default();
        #[cfg(target_os = "linux")]
        opts.set_allow_mmap_reads(true);
        let db = DB::open_for_read_only(&opts, path.as_ref(), false)
            .map_err(|e| GraphError::storage("Failed to open query generation", Some(e)))?;
        Ok(Self { db: Arc::new(db) })
    }

    /// Open or create a RocksDB database at the given path.
    ///
    /// # Arguments
    ///
    /// * `path` - Directory path for the database files
    ///
    /// # Errors
    ///
    /// Returns [`GraphError::Storage`] if the database cannot be opened.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let mut opts = Options::default();
        opts.create_if_missing(true);
        opts.create_missing_column_families(true);
        // Crash tolerance: a hard kill mid-write (the win32 crash loops, since
        // fixed) can leave a torn WAL tail. PointInTime recovery truncates the
        // trailing corrupt record and recovers everything before it, instead
        // of refusing to open. SST/MANIFEST corruption isn't covered here — the
        // poison-pill quarantine in `open_persistent_graph` is the backstop for
        // that, since a corrupt block surfaces as a native 0xC0000005 that no
        // open-time option can catch.
        opts.set_wal_recovery_mode(rocksdb::DBRecoveryMode::PointInTime);

        let db = DB::open(&opts, path.as_ref()).map_err(|e| {
            GraphError::storage(
                format!("Failed to open RocksDB at {:?}", path.as_ref()),
                Some(e),
            )
        })?;

        Ok(Self { db: Arc::new(db) })
    }

    /// Open with recovery from a stale `LOCK` file left by a prior crash.
    ///
    /// Falls back to a single retry only when the original failure looks
    /// lock-related AND an advisory-lock probe of `<path>/LOCK` succeeds —
    /// the probe is the authoritative signal that no live process still
    /// holds the inode. Without that double check we would happily steal a
    /// lock from a healthy concurrent process.
    ///
    /// Use this for production open-paths (server startup, persist). Tests
    /// and tools that want strict open-time conflict detection should
    /// continue to call [`Self::open`].
    pub fn open_with_stale_lock_recovery<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path_ref = path.as_ref();
        match Self::open(path_ref) {
            Ok(b) => Ok(b),
            Err(e) => {
                if is_lock_error(&e) && try_clear_stale_lock(path_ref) {
                    log::warn!(
                        "RocksDB at {:?} had a stale LOCK from a prior crash; cleared and retrying",
                        path_ref,
                    );
                    Self::open(path_ref)
                } else {
                    Err(e)
                }
            }
        }
    }

    /// Open a RocksDB database with custom options.
    ///
    /// For advanced use cases where specific RocksDB tuning is needed.
    ///
    /// # Errors
    ///
    /// Returns [`GraphError::Storage`] if the database cannot be opened.
    pub fn open_with_options<P: AsRef<Path>>(path: P, opts: Options) -> Result<Self> {
        let db = DB::open(&opts, path.as_ref()).map_err(|e| {
            GraphError::storage(
                format!("Failed to open RocksDB at {:?}", path.as_ref()),
                Some(e),
            )
        })?;

        Ok(Self { db: Arc::new(db) })
    }

    /// Open the database as a read-only **secondary** instance.
    ///
    /// A secondary opens the same on-disk database WITHOUT taking the primary's
    /// `LOCK`, so it can read a `graph.db` that a live writer (the watcher
    /// daemon) currently owns. It sees a point-in-time view of the primary's
    /// flushed state plus tailed WAL; call [`Self::try_catch_up_with_primary`]
    /// to pull in writes the primary has made since.
    ///
    /// `secondary_path` is a private scratch directory for the secondary's own
    /// info logs and manifest — it MUST be different from `primary_path`.
    ///
    /// Writes on a secondary instance fail; this is a read path only.
    ///
    /// # Errors
    ///
    /// Returns [`GraphError::Storage`] if the secondary cannot be opened (e.g.
    /// the primary database does not exist yet).
    pub fn open_as_secondary<P: AsRef<Path>, Q: AsRef<Path>>(
        primary_path: P,
        secondary_path: Q,
    ) -> Result<Self> {
        let opts = Options::default();
        let db = DB::open_as_secondary(&opts, primary_path.as_ref(), secondary_path.as_ref())
            .map_err(|e| {
                GraphError::storage(
                    format!(
                        "Failed to open RocksDB secondary at {:?} (primary {:?})",
                        secondary_path.as_ref(),
                        primary_path.as_ref()
                    ),
                    Some(e),
                )
            })?;

        Ok(Self { db: Arc::new(db) })
    }

    /// Pull in the primary's latest flushed writes.
    ///
    /// Only meaningful on an instance opened via [`Self::open_as_secondary`];
    /// a secondary does not auto-refresh, so callers invoke this before reads
    /// that must reflect the primary's current state. A no-op-ish call on a
    /// primary instance returns an error from RocksDB, which callers may ignore.
    ///
    /// # Errors
    ///
    /// Returns [`GraphError::Storage`] if catch-up fails.
    pub fn try_catch_up_with_primary(&self) -> Result<()> {
        self.db.try_catch_up_with_primary().map_err(|e| {
            GraphError::storage(
                "Failed to catch up RocksDB secondary with primary".to_string(),
                Some(e),
            )
        })
    }

    /// Get the underlying RocksDB database handle.
    ///
    /// Useful for advanced operations not exposed by the storage trait.
    pub fn db(&self) -> &Arc<DB> {
        &self.db
    }
}

/// Heuristic: does this storage error look like a `LOCK`-file failure?
///
/// RocksDB's `Error` type is opaque (string-only), so substring matching
/// is the only portable detector. Patterns checked here are the literal
/// strings the underlying C++ layer emits across the platforms we ship
/// (`IOError: While lock file ... LOCK`, `Resource temporarily unavailable`,
/// `lock hold`). False positives are safe — they only cause a probe; the
/// probe itself is what authorises cleanup.
fn is_lock_error(e: &GraphError) -> bool {
    use std::error::Error;
    // Walk the source chain so we catch the underlying rocksdb::Error too.
    let mut s = format!("{e}");
    let mut src: Option<&(dyn Error + 'static)> = e.source();
    while let Some(inner) = src {
        s.push('\n');
        s.push_str(&inner.to_string());
        src = inner.source();
    }
    let needles = [
        "lock",
        "LOCK",
        "Resource temporarily unavailable",
        "lock hold",
    ];
    needles.iter().any(|n| s.contains(n))
}

/// Probe `<db_path>/LOCK` for a live holder; remove it if none.
///
/// Returns `true` only when (a) the file exists, (b) an advisory-lock
/// probe succeeds — meaning no other process holds an exclusive lock on
/// the inode — and (c) the file was successfully removed. Any other
/// outcome returns `false` so the caller surfaces the original error
/// (real conflict, permission issue, missing parent dir, etc.).
///
/// The advisory probe uses the same lock primitive RocksDB itself uses
/// (fcntl on POSIX, LockFileEx on Windows), so a healthy concurrent
/// process is reliably detected and not stomped.
fn try_clear_stale_lock(db_path: &Path) -> bool {
    use fs2::FileExt;
    use std::fs::OpenOptions;

    let lock_path = db_path.join("LOCK");
    if !lock_path.exists() {
        return false;
    }
    let file = match OpenOptions::new().read(true).write(true).open(&lock_path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    if file.try_lock_exclusive().is_err() {
        return false;
    }
    let _ = FileExt::unlock(&file);
    drop(file);
    std::fs::remove_file(&lock_path).is_ok()
}

impl StorageBackend for RocksDBBackend {
    fn put(&mut self, key: &[u8], value: &[u8]) -> Result<()> {
        self.db
            .put(key, value)
            .map_err(|e| GraphError::storage("Failed to put key-value pair", Some(e)))
    }

    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.db
            .get(key)
            .map_err(|e| GraphError::storage("Failed to get value", Some(e)))
    }

    fn delete(&mut self, key: &[u8]) -> Result<()> {
        self.db
            .delete(key)
            .map_err(|e| GraphError::storage("Failed to delete key", Some(e)))
    }

    fn exists(&self, key: &[u8]) -> Result<bool> {
        self.db
            .get(key)
            .map(|opt| opt.is_some())
            .map_err(|e| GraphError::storage("Failed to check key existence", Some(e)))
    }

    fn scan_prefix(&self, prefix: &[u8]) -> Result<Vec<KeyValue>> {
        let mut results = Vec::new();
        self.visit_prefix(prefix, &mut |key, value| results.push((key.to_vec(), value.to_vec())))?;
        Ok(results)
    }

    fn visit_prefix(&self, prefix: &[u8], visit: &mut dyn FnMut(&[u8], &[u8])) -> Result<()> {
        let iter = self.db.prefix_iterator(prefix);

        for item in iter {
            let (key, value) =
                item.map_err(|e| GraphError::storage("Failed to iterate over prefix", Some(e)))?;

            // RocksDB prefix iterator may return keys beyond the prefix
            // so we need to check explicitly
            if !key.starts_with(prefix) {
                break;
            }

            visit(&key, &value);
        }

        Ok(())
    }

    fn write_batch(&mut self, operations: Vec<BatchOperation>) -> Result<()> {
        self.write_stream(&mut operations.into_iter())
    }

    fn write_stream(&mut self, operations: &mut dyn Iterator<Item = BatchOperation>) -> Result<()> {
        let mut batch = WriteBatch::default();

        for op in operations {
            match op {
                BatchOperation::Put { key, value } => {
                    batch.put(&key, &value);
                }
                BatchOperation::Delete { key } => {
                    batch.delete(&key);
                }
            }
        }

        self.db
            .write(batch)
            .map_err(|e| GraphError::storage("Failed to write batch", Some(e)))
    }

    fn flush(&mut self) -> Result<()> {
        self.db
            .flush()
            .map_err(|e| GraphError::storage("Failed to flush database", Some(e)))
    }
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// Added by CodeGraph Manager, 2026-10-25:.
// SPDX-License-Identifier: Apache-2.0

//! One shared writer handle per RocksDB store and process.
//!
//! RocksDB grants its `LOCK` to a single `open` per path, even inside one process: opening a store
//! per operation made concurrent requests fail with `Failed to open graph.db`. Every operation now
//! clones the same `Arc<DB>` handle from this registry; RocksDB is thread-safe for concurrent reads
//! and writes through it. The registry releases a handle once no clone has been alive for
//! `CODEGRAPH_STORE_IDLE_MS` (default 5000), so other local processes (daemon, other sessions) that
//! open the store briefly can still do so. Read-only opens take no `LOCK` and stay as they are.

use codegraph::RocksDBBackend;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Bounded retries while another process holds the `LOCK` (about one second).
const LOCK_RETRIES: u32 = 20;
const LOCK_RETRY_WAIT: Duration = Duration::from_millis(50);

struct Entry<T> {
    handle: T,
    released_since: Option<Instant>,
}

/// A registry of shared handles keyed by path, with idle release. `T` is cheap to clone and its
/// clones share one underlying resource; `alive` tells whether a clone is still in use.
pub(crate) struct Registry<T> {
    entries: Mutex<BTreeMap<PathBuf, Entry<T>>>,
    alive: fn(&T) -> bool,
}

impl<T: Clone> Registry<T> {
    pub(crate) const fn new(alive: fn(&T) -> bool) -> Self {
        Self { entries: Mutex::new(BTreeMap::new()), alive }
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, BTreeMap<PathBuf, Entry<T>>> {
        self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The shared handle of `path`, opened with `open` on first use or after an idle release.
    pub(crate) fn get<E>(&self, path: &Path, open: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let mut entries = self.entries();
        if let Some(entry) = entries.get_mut(path) {
            entry.released_since = None;
            return Ok(entry.handle.clone());
        }
        let handle = open()?;
        entries.insert(path.to_path_buf(), Entry { handle: handle.clone(), released_since: None });
        start_reaper();
        Ok(handle)
    }

    /// Release handles no clone has used for `idle`; returns how many were released.
    pub(crate) fn release_idle(&self, idle: Duration) -> usize {
        let now = Instant::now();
        let mut entries = self.entries();
        let before = entries.len();
        entries.retain(|_, entry| {
            if (self.alive)(&entry.handle) {
                entry.released_since = None;
                return true;
            }
            let since = *entry.released_since.get_or_insert(now);
            now.duration_since(since) < idle
        });
        before - entries.len()
    }

    /// Release every handle without live clones (shutdown, tests).
    pub(crate) fn close_idle_now(&self) -> usize {
        self.release_idle(Duration::ZERO)
    }

    pub(crate) fn len(&self) -> usize {
        self.entries().len()
    }

    pub(crate) fn forget(&self, path: &Path) {
        self.entries().remove(path);
    }

    pub(crate) fn contains(&self, path: &Path) -> bool {
        self.entries().contains_key(path)
    }
}

/// Handles of the writable `graph.db`-family stores of this process.
static STORES: Registry<RocksDBBackend> = Registry::new(|backend| backend.shared_count() > 1);

/// Idle time before a handle without users is released.
pub(crate) fn idle_timeout() -> Duration {
    std::env::var("CODEGRAPH_STORE_IDLE_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(5))
}

fn is_lock_error(error: &str) -> bool {
    error.contains("lock") || error.contains("LOCK") || error.contains("Resource temporarily unavailable")
}

/// The shared writable handle of the RocksDB store at `path`: opened once (with stale-`LOCK`
/// recovery), with bounded retries while another process holds the `LOCK`.
pub(crate) fn writer(path: &Path) -> Result<RocksDBBackend, String> {
    STORES.get(path, || {
        let mut attempt = 0;
        loop {
            match RocksDBBackend::open_with_stale_lock_recovery(path) {
                Ok(backend) => return Ok(backend),
                Err(error) => {
                    // the LOCK detail is in the source chain, not in the top-level message
                    let mut message = error.to_string();
                    let mut source = std::error::Error::source(&error);
                    while let Some(inner) = source {
                        message.push_str(": ");
                        message.push_str(&inner.to_string());
                        source = inner.source();
                    }
                    if attempt >= LOCK_RETRIES || !is_lock_error(&message) {
                        return Err(message);
                    }
                    attempt += 1;
                    std::thread::sleep(LOCK_RETRY_WAIT);
                }
            }
        }
    })
}

/// Drop the registry's handle of `path` whatever its users (store moved aside or deleted);
/// clones still in use keep their database until they end.
pub(crate) fn forget(path: &Path) {
    STORES.forget(path);
}

/// Release the handles nobody uses (shutdown, tests).
pub(crate) fn close_idle_now() -> usize {
    STORES.close_idle_now() + crate::memory::release_idle_memory_stores(Duration::ZERO)
}

/// Background release of idle handles, started on first use.
fn start_reaper() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("codegraph-store-reaper".into())
            .spawn(|| loop {
                let idle = idle_timeout();
                std::thread::sleep((idle / 4).clamp(Duration::from_millis(50), Duration::from_secs(1)));
                STORES.release_idle(idle);
                crate::memory::release_idle_memory_stores(idle);
            });
    });
}

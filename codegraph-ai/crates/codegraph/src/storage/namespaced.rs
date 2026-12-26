// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Implements visit_prefix and write_stream for the namespaced
//   backend, with batch writes streamed through the prefix; extends tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Namespaced storage backend wrapper.
//!
//! Wraps any [`StorageBackend`] and prepends a namespace prefix to all keys.
//! This enables multiple projects to share a single database (e.g., one RocksDB)
//! with per-project key isolation.
//!
//! ## Key Scheme
//!
//! Given namespace `"my-project-a1b2"`, keys are prefixed as:
//! - `node:0` → `my-project-a1b2:node:0`
//! - `edge:5` → `my-project-a1b2:edge:5`
//! - `meta:counters` → `my-project-a1b2:meta:counters`

use super::{BatchOperation, KeyValue, StorageBackend};
use crate::error::Result;

/// A storage backend wrapper that namespaces all keys with a project prefix.
///
/// This allows multiple projects to coexist in a single database instance.
/// Each project's data is isolated by key prefix, and `scan_prefix` operations
/// are automatically scoped to the namespace.
pub struct NamespacedBackend {
    inner: Box<dyn StorageBackend>,
    prefix: Vec<u8>,
}

impl NamespacedBackend {
    /// Create a new namespaced backend wrapping the given inner backend.
    ///
    /// # Arguments
    ///
    /// * `inner` - The underlying storage backend
    /// * `namespace` - Project namespace (e.g., `"myproject-a1b2"`)
    pub fn new(inner: Box<dyn StorageBackend>, namespace: &str) -> Self {
        Self {
            inner,
            prefix: format!("{namespace}:").into_bytes(),
        }
    }

    /// Get the namespace string (without trailing colon).
    pub fn namespace(&self) -> &str {
        let prefix_str = std::str::from_utf8(&self.prefix).unwrap_or("");
        prefix_str.trim_end_matches(':')
    }

    fn prefixed_key(&self, key: &[u8]) -> Vec<u8> {
        let mut prefixed = Vec::with_capacity(self.prefix.len() + key.len());
        prefixed.extend_from_slice(&self.prefix);
        prefixed.extend_from_slice(key);
        prefixed
    }

    fn strip_prefix<'a>(&self, key: &'a [u8]) -> &'a [u8] {
        if key.starts_with(&self.prefix) {
            &key[self.prefix.len()..]
        } else {
            key
        }
    }
}

impl StorageBackend for NamespacedBackend {
    fn put(&mut self, key: &[u8], value: &[u8]) -> Result<()> {
        self.inner.put(&self.prefixed_key(key), value)
    }

    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.inner.get(&self.prefixed_key(key))
    }

    fn delete(&mut self, key: &[u8]) -> Result<()> {
        self.inner.delete(&self.prefixed_key(key))
    }

    fn exists(&self, key: &[u8]) -> Result<bool> {
        self.inner.exists(&self.prefixed_key(key))
    }

    fn visit_prefix(&self, prefix: &[u8], visit: &mut dyn FnMut(&[u8], &[u8])) -> Result<()> {
        self.inner.visit_prefix(&self.prefixed_key(prefix), &mut |key, value| {
            visit(self.strip_prefix(key), value);
        })
    }

    fn scan_prefix(&self, prefix: &[u8]) -> Result<Vec<KeyValue>> {
        let namespaced_prefix = self.prefixed_key(prefix);
        let results = self.inner.scan_prefix(&namespaced_prefix)?;

        // Strip the namespace prefix from returned keys so callers see
        // the same keys they would with an un-namespaced backend.
        Ok(results
            .into_iter()
            .map(|(k, v)| (self.strip_prefix(&k).to_vec(), v))
            .collect())
    }

    fn write_batch(&mut self, operations: Vec<BatchOperation>) -> Result<()> {
        self.write_stream(&mut operations.into_iter())
    }

    fn write_stream(&mut self, operations: &mut dyn Iterator<Item = BatchOperation>) -> Result<()> {
        let prefix = &self.prefix;
        let mut namespaced_ops = operations
            .into_iter()
            .map(|op| match op {
                BatchOperation::Put { key, value } => BatchOperation::Put {
                    key: [prefix.as_slice(), key.as_slice()].concat(),
                    value,
                },
                BatchOperation::Delete { key } => BatchOperation::Delete {
                    key: [prefix.as_slice(), key.as_slice()].concat(),
                },
            });

        self.inner.write_stream(&mut namespaced_ops)
    }

    fn flush(&mut self) -> Result<()> {
        self.inner.flush()
    }
}

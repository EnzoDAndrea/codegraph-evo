// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Removes the test code.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Query caching for performance optimization.

use codegraph::NodeId;
use dashmap::DashMap;
use lru::LruCache;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tower_lsp::lsp_types::{Location, Range};

/// Cache for definition lookups.
type DefinitionCache = DashMap<(PathBuf, u32, u32), NodeId>;

/// Cache for references lookups.
type ReferencesCache = DashMap<NodeId, Vec<Location>>;

/// Caches for expensive queries.
pub struct QueryCache {
    /// Fast lookup cache for definitions.
    definitions: DefinitionCache,

    /// Fast lookup cache for references.
    references: ReferencesCache,

    /// LRU cache for call hierarchy results.
    call_hierarchies: Mutex<LruCache<NodeId, CallHierarchyCache>>,

    /// LRU cache for dependency graph results.
    dependency_graphs: Mutex<LruCache<(PathBuf, usize), DependencyGraphCache>>,

    /// LRU cache for AI context results.
    ai_contexts: Mutex<LruCache<(NodeId, String), AIContextCache>>,

    /// LRU cache for AI agent symbol search results.
    symbol_searches: Mutex<LruCache<String, SymbolSearchCache>>,

    /// LRU cache for AI agent graph traversal results.
    traversals: Mutex<LruCache<(NodeId, String, u32), TraversalCache>>,
}

/// Cached call hierarchy data.
#[derive(Clone)]
pub struct CallHierarchyCache {
    pub incoming: Vec<(NodeId, Vec<Range>)>,
    pub outgoing: Vec<(NodeId, Vec<Range>)>,
}

/// Cached dependency graph data.
#[derive(Clone)]
pub struct DependencyGraphCache {
    pub nodes: Vec<NodeId>,
    pub edges: Vec<(NodeId, NodeId, String)>,
}

/// Cached AI context data.
#[derive(Clone)]
pub struct AIContextCache {
    pub primary_code: String,
    pub related_symbols: Vec<(NodeId, String, f64)>,
}

/// Cached AI query symbol search results.
#[derive(Clone)]
pub struct SymbolSearchCache {
    pub results: Vec<(NodeId, f32, String)>, // (node_id, score, match_reason)
    pub total_matches: usize,
    pub query_time_ms: u64,
}

/// Cached AI query traversal results.
#[derive(Clone)]
pub struct TraversalCache {
    pub nodes: Vec<(NodeId, u32, String)>, // (node_id, depth, edge_type)
    pub query_time_ms: u64,
}

impl QueryCache {
    /// Create a new cache with the specified capacity.
    pub fn new(capacity: usize) -> Self {
        let capacity = NonZeroUsize::new(capacity).unwrap_or(NonZeroUsize::new(100).unwrap());

        Self {
            definitions: DashMap::new(),
            references: DashMap::new(),
            call_hierarchies: Mutex::new(LruCache::new(capacity)),
            dependency_graphs: Mutex::new(LruCache::new(
                NonZeroUsize::new(capacity.get() / 2).unwrap_or(NonZeroUsize::new(50).unwrap()),
            )),
            ai_contexts: Mutex::new(LruCache::new(capacity)),
            symbol_searches: Mutex::new(LruCache::new(capacity)),
            traversals: Mutex::new(LruCache::new(capacity)),
        }
    }

    // ==========================================
    // Definition Cache
    // ==========================================

    /// Get cached definition.
    pub fn get_definition(&self, path: &Path, line: u32, character: u32) -> Option<NodeId> {
        self.definitions
            .get(&(path.to_path_buf(), line, character))
            .map(|v| *v)
    }

    /// Store definition in cache.
    pub fn set_definition(&self, path: PathBuf, line: u32, character: u32, node_id: NodeId) {
        self.definitions.insert((path, line, character), node_id);
    }

    // ==========================================
    // References Cache
    // ==========================================

    /// Get cached references.
    pub fn get_references(&self, node_id: NodeId) -> Option<Vec<Location>> {
        self.references.get(&node_id).map(|v| v.clone())
    }

    /// Store references in cache.
    pub fn set_references(&self, node_id: NodeId, locations: Vec<Location>) {
        self.references.insert(node_id, locations);
    }

    // ==========================================
    // Call Hierarchy Cache
    // ==========================================

    /// Get cached call hierarchy.
    pub fn get_call_hierarchy(&self, node_id: NodeId) -> Option<CallHierarchyCache> {
        self.call_hierarchies.lock().ok()?.get(&node_id).cloned()
    }

    /// Store call hierarchy in cache.
    pub fn set_call_hierarchy(&self, node_id: NodeId, cache: CallHierarchyCache) {
        if let Ok(mut guard) = self.call_hierarchies.lock() {
            guard.put(node_id, cache);
        }
    }

    // ==========================================
    // Dependency Graph Cache
    // ==========================================

    /// Get cached dependency graph.
    pub fn get_dependency_graph(&self, path: &Path, depth: usize) -> Option<DependencyGraphCache> {
        self.dependency_graphs
            .lock()
            .ok()?
            .get(&(path.to_path_buf(), depth))
            .cloned()
    }

    /// Store dependency graph in cache.
    pub fn set_dependency_graph(&self, path: PathBuf, depth: usize, cache: DependencyGraphCache) {
        if let Ok(mut guard) = self.dependency_graphs.lock() {
            guard.put((path, depth), cache);
        }
    }

    // ==========================================
    // AI Context Cache
    // ==========================================

    /// Get cached AI context.
    pub fn get_ai_context(&self, node_id: NodeId, context_type: &str) -> Option<AIContextCache> {
        self.ai_contexts
            .lock()
            .ok()?
            .get(&(node_id, context_type.to_string()))
            .cloned()
    }

    /// Store AI context in cache.
    pub fn set_ai_context(&self, node_id: NodeId, context_type: String, cache: AIContextCache) {
        if let Ok(mut guard) = self.ai_contexts.lock() {
            guard.put((node_id, context_type), cache);
        }
    }

    // ==========================================
    // AI Agent Symbol Search Cache
    // ==========================================

    /// Get cached symbol search results.
    /// The key is a normalized query string (e.g., "query:user scope:workspace limit:10").
    pub fn get_symbol_search(&self, query_key: &str) -> Option<SymbolSearchCache> {
        self.symbol_searches.lock().ok()?.get(query_key).cloned()
    }

    /// Store symbol search results in cache.
    pub fn set_symbol_search(&self, query_key: String, cache: SymbolSearchCache) {
        if let Ok(mut guard) = self.symbol_searches.lock() {
            guard.put(query_key, cache);
        }
    }

    // ==========================================
    // AI Agent Traversal Cache
    // ==========================================

    /// Get cached traversal results.
    /// Key is (start_node_id, direction, depth).
    pub fn get_traversal(
        &self,
        node_id: NodeId,
        direction: &str,
        depth: u32,
    ) -> Option<TraversalCache> {
        self.traversals
            .lock()
            .ok()?
            .get(&(node_id, direction.to_string(), depth))
            .cloned()
    }

    /// Store traversal results in cache.
    pub fn set_traversal(
        &self,
        node_id: NodeId,
        direction: String,
        depth: u32,
        cache: TraversalCache,
    ) {
        if let Ok(mut guard) = self.traversals.lock() {
            guard.put((node_id, direction, depth), cache);
        }
    }

    // ==========================================
    // Invalidation
    // ==========================================

    /// Invalidate all cache entries for a file.
    pub fn invalidate_file(&self, path: &PathBuf) {
        // Remove definition entries for this file
        self.definitions.retain(|(p, _, _), _| p != path);

        // Clear references cache (could be more selective)
        self.references.clear();

        // Clear call hierarchies
        if let Ok(mut guard) = self.call_hierarchies.lock() {
            guard.clear();
        }

        // Remove dependency graphs for this file
        if let Ok(mut guard) = self.dependency_graphs.lock() {
            // Note: LRU doesn't have retain, so we need to work around this
            // For now, just clear if the path matches the first in key
            guard.clear();
        }
    }

    /// Invalidate entire cache.
    pub fn invalidate_all(&self) {
        self.definitions.clear();
        self.references.clear();

        if let Ok(mut guard) = self.call_hierarchies.lock() {
            guard.clear();
        }

        if let Ok(mut guard) = self.dependency_graphs.lock() {
            guard.clear();
        }

        if let Ok(mut guard) = self.ai_contexts.lock() {
            guard.clear();
        }

        if let Ok(mut guard) = self.symbol_searches.lock() {
            guard.clear();
        }

        if let Ok(mut guard) = self.traversals.lock() {
            guard.clear();
        }
    }

    /// Get cache statistics.
    pub fn stats(&self) -> CacheStats {
        CacheStats {
            definitions_count: self.definitions.len(),
            references_count: self.references.len(),
            call_hierarchies_count: self.call_hierarchies.lock().map(|g| g.len()).unwrap_or(0),
            dependency_graphs_count: self.dependency_graphs.lock().map(|g| g.len()).unwrap_or(0),
            ai_contexts_count: self.ai_contexts.lock().map(|g| g.len()).unwrap_or(0),
            symbol_searches_count: self.symbol_searches.lock().map(|g| g.len()).unwrap_or(0),
            traversals_count: self.traversals.lock().map(|g| g.len()).unwrap_or(0),
        }
    }
}

/// Cache statistics.
pub struct CacheStats {
    pub definitions_count: usize,
    pub references_count: usize,
    pub call_hierarchies_count: usize,
    pub dependency_graphs_count: usize,
    pub ai_contexts_count: usize,
    pub symbol_searches_count: usize,
    pub traversals_count: usize,
}

impl Default for QueryCache {
    fn default() -> Self {
        Self::new(1000)
    }
}

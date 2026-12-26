// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds scoped post-edit resolution per language, with resolver
//   modules for Rust, COBOL, Clojure, C/C++, C#, proto and TypeScript decorators and supertypes.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! File system watcher for incremental updates.

use crate::ai_query::QueryEngine;
use crate::embed_queue::EmbedQueue;
use crate::index::SymbolIndex;
use crate::memory::MemoryManager;
use crate::parser_registry::ParserRegistry;
use codegraph::CodeGraph;
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, RwLock};
use tower_lsp::lsp_types::MessageType;
use tower_lsp::Client;

/// Default debounce interval in milliseconds.
const DEFAULT_DEBOUNCE_MS: u64 = 300;

/// File system watcher that triggers re-parsing on changes.
pub struct FileWatcher {
    _watcher: RecommendedWatcher,
}

impl FileWatcher {
    /// Create a new file watcher with debouncing.
    pub fn new(
        graph: Arc<RwLock<CodeGraph>>,
        parsers: Arc<ParserRegistry>,
        client: Client,
        memory_manager: Arc<MemoryManager>,
        symbol_index: Arc<SymbolIndex>,
        query_engine: Arc<QueryEngine>,
        embed_queue: EmbedQueue,
    ) -> Result<Self, notify::Error> {
        let (tx, mut rx) = mpsc::channel::<Event>(100);

        let watcher = RecommendedWatcher::new(
            move |res: Result<Event, notify::Error>| {
                if let Ok(event) = res {
                    // Use blocking_send since this is called from a sync context
                    let _ = tx.blocking_send(event);
                }
            },
            Config::default(),
        )?;

        // Spawn event handler task with debouncing
        let graph_clone = Arc::clone(&graph);
        let parsers_clone = Arc::clone(&parsers);
        let client_clone = client.clone();
        let memory_clone = Arc::clone(&memory_manager);
        let symbol_index_clone = Arc::clone(&symbol_index);
        let query_engine_clone = Arc::clone(&query_engine);
        let embed_queue_clone = embed_queue.clone();

        tokio::spawn(async move {
            let debounce_duration = Duration::from_millis(DEFAULT_DEBOUNCE_MS);
            let mut pending_events: HashMap<PathBuf, (EventKind, Instant)> = HashMap::new();

            loop {
                // Use tokio::select to handle both incoming events and debounce timeouts
                tokio::select! {
                    event = rx.recv() => {
                        match event {
                            Some(event) => {
                                // Accumulate events with debouncing
                                for path in event.paths {
                                    pending_events.insert(path, (event.kind, Instant::now()));
                                }
                            }
                            None => break, // Channel closed
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {
                        // Process any events that have been pending long enough
                        let now = Instant::now();
                        let mut to_process = Vec::new();

                        pending_events.retain(|path, (kind, timestamp)| {
                            if now.duration_since(*timestamp) >= debounce_duration {
                                to_process.push((path.clone(), *kind));
                                false
                            } else {
                                true
                            }
                        });

                        // Process debounced events
                        for (path, kind) in to_process {
                            let event = Event {
                                kind,
                                paths: vec![path],
                                attrs: Default::default(),
                            };
                            Self::handle_event(
                                &graph_clone,
                                &parsers_clone,
                                &client_clone,
                                &memory_clone,
                                &symbol_index_clone,
                                &query_engine_clone,
                                &embed_queue_clone,
                                event,
                            )
                            .await;
                        }
                    }
                }
            }
        });

        Ok(Self { _watcher: watcher })
    }

    /// Start watching a directory.
    pub fn watch(&mut self, path: &Path) -> Result<(), notify::Error> {
        self._watcher.watch(path, RecursiveMode::Recursive)
    }

    /// Stop watching a directory.
    pub fn unwatch(&mut self, path: &Path) -> Result<(), notify::Error> {
        self._watcher.unwatch(path)
    }

    /// Handle a file system event.
    #[allow(clippy::too_many_arguments)]
    async fn handle_event(
        graph: &Arc<RwLock<CodeGraph>>,
        parsers: &Arc<ParserRegistry>,
        client: &Client,
        memory_manager: &Arc<MemoryManager>,
        symbol_index: &Arc<SymbolIndex>,
        query_engine: &Arc<QueryEngine>,
        embed_queue: &EmbedQueue,
        event: Event,
    ) {
        let _guard = match embed_queue.mutation_guard().await {
            Ok(guard) => guard,
            Err(code) => {
                tracing::warn!("{}", code);
                return;
            }
        };
        match event.kind {
            EventKind::Create(_) | EventKind::Modify(_) => {
                for path in event.paths {
                    // Skip non-parseable files
                    if !parsers.can_parse(&path) {
                        continue;
                    }

                    if let Err(e) = Self::handle_file_change(
                        graph,
                        parsers,
                        memory_manager,
                        symbol_index,
                        query_engine,
                        embed_queue,
                        &path,
                    )
                    .await
                    {
                        client
                            .log_message(
                                MessageType::WARNING,
                                format!("Error processing {}: {}", path.display(), e),
                            )
                            .await;
                    } else {
                        tracing::debug!("Re-indexed: {}", path.display());
                    }
                }
            }
            EventKind::Remove(_) => {
                for path in event.paths {
                    if let Err(e) = Self::handle_file_remove(
                        graph,
                        memory_manager,
                        symbol_index,
                        embed_queue,
                        &path,
                    )
                    .await
                    {
                        client
                            .log_message(
                                MessageType::WARNING,
                                format!("Error removing {}: {}", path.display(), e),
                            )
                            .await;
                    } else {
                        tracing::debug!("Removed from index: {}", path.display());
                    }
                }
            }
            _ => {}
        }
    }

    /// Handle a file creation or modification.
    #[allow(clippy::too_many_arguments)]
    async fn handle_file_change(
        graph: &Arc<RwLock<CodeGraph>>,
        parsers: &Arc<ParserRegistry>,
        memory_manager: &Arc<MemoryManager>,
        symbol_index: &Arc<SymbolIndex>,
        query_engine: &Arc<QueryEngine>,
        embed_queue: &EmbedQueue,
        path: &Path,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        // Read supported source before selecting shared C/C++ headers.
        if !parsers.can_parse(path) { return Ok(()); }
        let content = tokio::fs::read_to_string(path).await?;
        let parser = match parsers.parser_for_source(path, &content) {
            Some(p) => p, None => return Ok(()),
        };

        let path_str = path.to_string_lossy().to_string();
        let node_id_strings: Vec<String>;

        // Scope the graph lock
        {
            let mut graph = graph.write().await;

            // Collect node IDs before removal for memory invalidation
            node_id_strings = Self::collect_file_node_ids(&graph, path);

            // Remove existing nodes for this file
            for node_id in Self::owned_node_ids(&graph, path) {
                let _ = graph.delete_node(node_id);
            }

            // Parse and add new nodes; a file that no longer parses still leaves the other files resolved
            let parsed = parser.parse_source(&content, path, &mut graph);

            // Resolve cross-file imports after parsing
            GraphUpdater::resolve_changed_files(&mut graph, parsers, &[path.to_path_buf()]);
            let file_info = parsed?;

            // Keep the LSP symbol index (hover/goto) in sync with the graph.
            symbol_index.add_file(path.to_path_buf(), &file_info, &graph);
        }

        // Refresh caller/callee/import indexes, then queue re-embedding.
        query_engine.build_indexes().await;
        embed_queue.enqueue(path.to_path_buf());

        // Auto-invalidate memories linked to changed nodes (after releasing graph lock)
        if !node_id_strings.is_empty() {
            let reason = format!("File modified: {}", path_str);
            if let Err(e) = memory_manager
                .invalidate_for_code_nodes(&node_id_strings, &reason)
                .await
            {
                tracing::warn!("Failed to invalidate memories for {}: {}", path_str, e);
            }
        }

        Ok(())
    }

    /// Handle a file removal.
    async fn handle_file_remove(
        graph: &Arc<RwLock<CodeGraph>>,
        memory_manager: &Arc<MemoryManager>,
        symbol_index: &Arc<SymbolIndex>,
        embed_queue: &EmbedQueue,
        path: &Path,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let path_str = path.to_string_lossy().to_string();
        let node_id_strings: Vec<String>;

        // Scope the graph lock
        {
            let mut graph = graph.write().await;

            // Collect node IDs before removal for memory invalidation
            node_id_strings = Self::collect_file_node_ids(&graph, path);

            Self::remove_file_nodes(&mut graph, path)?;
        }

        // Drop the file's symbols from the hover index; queue a pass to prune
        // the now-orphaned vectors (update_file_vectors finds nothing to add).
        symbol_index.remove_file(path);
        embed_queue.enqueue(path.to_path_buf());

        // Auto-invalidate memories linked to deleted nodes
        if !node_id_strings.is_empty() {
            let reason = format!("File deleted: {}", path_str);
            if let Err(e) = memory_manager
                .invalidate_for_code_nodes(&node_id_strings, &reason)
                .await
            {
                tracing::warn!("Failed to invalidate memories for {}: {}", path_str, e);
            }
        }

        Ok(())
    }

    /// Collect all node IDs for a file (for memory invalidation).
    pub(crate) fn collect_file_node_ids(graph: &CodeGraph, path: &Path) -> Vec<String> {
        Self::owned_node_ids(graph, path)
            .iter()
            .map(|n| n.to_string())
            .collect()
    }

    /// Exact ownership includes metadata nodes without a symbol location.
    pub(crate) fn owned_node_ids(graph: &CodeGraph, path: &Path) -> Vec<codegraph::NodeId> {
        let path = path.to_string_lossy();
        graph.iter_nodes().filter_map(|(id, n)| {
            (n.properties.get_string("path") == Some(path.as_ref())
                || n.properties.get_string("owner_path") == Some(path.as_ref()))
                .then_some(id)
        }).collect()
    }

    /// The nodes of many files, in one pass over the graph.
    pub(crate) fn nodes_owned_by(graph: &CodeGraph, paths: &std::collections::HashSet<PathBuf>) -> Vec<codegraph::NodeId> {
        let paths: std::collections::HashSet<_> = paths.iter().map(|path| path.to_string_lossy()).collect();
        graph.iter_nodes().filter_map(|(id, n)| {
            ["path", "owner_path"].iter().any(|key| n.properties.get_string(key).is_some_and(|path| paths.contains(path))).then_some(id)
        }).collect()
    }

    /// Remove all nodes associated with a file from the graph.
    pub(crate) fn remove_file_nodes(
        graph: &mut CodeGraph,
        path: &Path,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        for node_id in Self::owned_node_ids(graph, path) {
            let _ = graph.delete_node(node_id);
        }

        GraphUpdater::resolve_cross_file_imports(graph);
        Ok(())
    }
}

/// Graph updater for batch operations.
pub struct GraphUpdater;

impl GraphUpdater {
    /// Batch update multiple files.
    pub async fn update_files(
        graph: &Arc<RwLock<CodeGraph>>,
        parsers: &Arc<ParserRegistry>,
        files: &[(PathBuf, String)],
    ) -> BatchUpdateResult {
        let mut succeeded = Vec::new();
        let mut failed = Vec::new();

        let mut graph_guard = graph.write().await;

        for (path, content) in files {
            if let Some(parser) = parsers.parser_for_source(path, content) {
                // Remove old nodes
                for node_id in FileWatcher::owned_node_ids(&graph_guard, path) {
                    let _ = graph_guard.delete_node(node_id);
                }

                // Parse new content
                match parser.parse_source(content, path, &mut graph_guard) {
                    Ok(info) => succeeded.push((path.clone(), info)),
                    Err(e) => failed.push((path.clone(), e.to_string())),
                }
            }
        }

        // Post-process: resolve cross-file import edges to actual symbol nodes
        Self::resolve_cross_file_imports(&mut graph_guard);

        BatchUpdateResult { succeeded, failed }
    }

    /// Resolve import edges to actual symbol nodes across files.
    ///
    /// After parsing all files, import edges may point to placeholder module nodes
    /// with relative path strings like "./toolManager". This function:
    /// 1. Finds all import edges with a `symbols` property
    /// 2. Looks up the actual symbol nodes by name in the graph
    /// 3. Creates direct import edges from the importing file to the symbol nodes
    ///
    /// This should be called after any parse operation to ensure cross-file
    /// imports are properly resolved.
    pub fn resolve_cross_file_imports(graph: &mut CodeGraph) {
        Self::resolve_scope(graph, None);
    }

    /// after the files `changed` were added, reparsed or removed, only the resolvers of the
    /// languages that can see them; the edges are those of a complete resolution. A file of a language without a known
    /// group resolves everything.
    pub fn resolve_changed_files(graph: &mut CodeGraph, parsers: &ParserRegistry, changed: &[PathBuf]) {
        let groups: Option<std::collections::HashSet<&'static str>> =
            changed.iter().map(|path| parsers.language_for_path(path).and_then(resolver_group)).collect();
        Self::resolve_scope(graph, groups.as_ref());
    }

    fn resolve_scope(graph: &mut CodeGraph, scope: Option<&std::collections::HashSet<&'static str>>) {
        let within = |group: &str| scope.is_none_or(|groups| groups.contains(group));
        use codegraph::{EdgeType, NodeType, PropertyMap};
        // the functions used as values are decided with the calls
        let in_scope = |language: &str| resolver_group(language).is_none_or(|group| within(group));
        held_functions::restore(graph, in_scope);
        let before = function_values::inject(graph, in_scope);

        if within("python") {
            codegraph_python::correctness::resolve(graph);
        }
        if within("rust") {
            rust_bindings::resolve_imports(graph);
            rust_bindings::resolve_type_refs(graph);
            // Rust attributes (derive, procedural macro attributes)
            rust_bindings::resolve_annotations(graph);
        }
        if within("cobol") {
            cobol_bindings::resolve(graph);
        }
        if within("jvm") {
            clojure_bindings::resolve(graph);
        }
        if within("c") {
            c_bindings::resolve(graph);
            cpp_bindings::resolve(graph);
        }
        // C# types by namespace, containing namespaces and usings
        if within("csharp") {
            csharp_bindings::resolve(graph);
        }
        if within("dart") {
            dart_bindings::resolve(graph);
        }
        if within("beam") {
            elixir_bindings::resolve(graph);
        }
        if within("elm") {
            elm_bindings::resolve(graph);
        }
        if within("beam") {
            erlang_bindings::resolve(graph);
        }
        if within("fortran") {
            fortran_bindings::resolve(graph);
        }
        // Go package pass (method sets, receiver field chains).
        if within("go") {
            go_bindings::resolve(graph);
        }
        if within("jvm") {
            groovy_bindings::resolve(graph);
        }
        if within("haskell") {
            haskell_bindings::resolve(graph);
        }
        if within("jvm") {
            java_bindings::resolve(graph);
        }
        if within("hcl") {
            hcl_bindings::resolve(graph);
        }
        if within("julia") {
            julia_bindings::resolve(graph);
        }
        if within("jvm") {
            kotlin_bindings::resolve(graph);
        }
        if within("lua") {
            lua_bindings::resolve(graph);
        }
        if within("c") {
            objc_bindings::resolve(graph);
        }
        if within("ocaml") {
            ocaml_bindings::resolve(graph);
        }
        if within("perl") {
            perl_bindings::resolve(graph);
        }
        if within("php") {
            php_bindings::resolve(graph);
        }
        if within("r") {
            r_bindings::resolve(graph);
        }
        if within("ruby") {
            ruby_bindings::resolve(graph);
        }
        if within("jvm") {
            scala_bindings::resolve(graph);
        }
        if within("solidity") {
            solidity_bindings::resolve(graph);
        }
        if within("c") {
            swift_bindings::resolve(graph);
        }
        if within("tcl") {
            tcl_bindings::resolve(graph);
        }
        // sites after `source` proven by the script's order and the sourced files
        if within("bash") {
            bash_bindings::resolve(graph);
        }
        // Cargo workspace inheritance
        if within("rust") {
            toml_bindings::resolve(graph);
        }
        if within("verilog") {
            verilog_bindings::resolve(graph);
        }
        if within("zig") {
            zig_bindings::resolve(graph);
        }
        // C-family attribute macros of other files reached by `#include`
        cfamily_attribute_bindings::resolve(graph);
        // annotation, decorator and attribute uses to their repository declarations
        annotation_bindings::resolve(graph);

        // Collect all file nodes and their import edges
        let file_nodes: Vec<_> = graph
            .query()
            .node_type(NodeType::CodeFile)
            .execute()
            .unwrap_or_default();

        // Build a map of symbol name -> node ID for quick lookup.
        // When multiple symbols share a name (e.g. platform-specific stubs),
        // prefer the non-stub version (higher complexity / more lines).
        let mut symbol_map: std::collections::HashMap<String, codegraph::NodeId> =
            std::collections::HashMap::new();

        // Index all functions — prefer non-stub implementations over stubs
        if let Ok(functions) = graph.query().node_type(NodeType::Function).execute() {
            for func_id in functions {
                if let Ok(node) = graph.get_node(func_id) {
                    // a signature declares, it is never the target of an import or a call
                    if node.properties.get_bool("is_signature") == Some(true) {
                        continue;
                    }
                    if let Some(name) = node.properties.get_string("name") {
                        let name = name.to_string();
                        if let Some(&existing_id) = symbol_map.get(&name) {
                            // Prefer the version with higher complexity (non-stub)
                            let existing_score = symbol_weight(graph, existing_id);
                            let new_score = symbol_weight(graph, func_id);
                            if new_score > existing_score {
                                symbol_map.insert(name, func_id);
                            }
                        } else {
                            symbol_map.insert(name, func_id);
                        }
                    }
                }
            }
        }

        // Index all classes
        if let Ok(classes) = graph.query().node_type(NodeType::Class).execute() {
            for class_id in classes {
                if let Ok(node) = graph.get_node(class_id) {
                    if let Some(name) = node.properties.get_string("name") {
                        symbol_map.insert(name.to_string(), class_id);
                    }
                }
            }
        }

        // Index all interfaces
        if let Ok(interfaces) = graph.query().node_type(NodeType::Interface).execute() {
            for interface_id in interfaces {
                if let Ok(node) = graph.get_node(interface_id) {
                    if let Some(name) = node.properties.get_string("name") {
                        symbol_map.insert(name.to_string(), interface_id);
                    }
                }
            }
        }

        // snapshot imports once; never rescan a file's entire
        // adjacency for each neighbor, symbol or unresolved call.
        let mut imports_by_file: HashMap<codegraph::NodeId, Vec<PropertyMap>> = HashMap::new();
        let mut import_pairs = std::collections::HashSet::new();
        let mut import_bindings = std::collections::HashSet::new();
        for (_, edge) in graph.iter_edges() {
            if edge.edge_type != EdgeType::Imports { continue; }
            import_pairs.insert((edge.source_id, edge.target_id));
            import_bindings.insert((edge.source_id, edge.target_id,
                edge.properties.get_string("imported_symbol").map(str::to_owned),
                edge.properties.get_string("alias").map(str::to_owned)));
            if edge.properties.get_string_list_compat("symbols").is_some() {
                imports_by_file.entry(edge.source_id).or_default().push(edge.properties.clone());
            }
        }
        let mut module_symbols: HashMap<(String, String), std::collections::HashSet<codegraph::NodeId>> = HashMap::new();
        let mut files_by_path = HashMap::new();
        for (id, node) in graph.iter_nodes() {
            if node.node_type == NodeType::CodeFile {
                if let Some(path) = node.properties.get_string("path") {
                    files_by_path.entry(path.to_owned()).or_insert((id,
                        node.properties.get_string("language").map(str::to_owned)));
                }
            }
            if matches!(node.node_type, NodeType::Function | NodeType::Class | NodeType::Interface)
                && node.properties.get_bool("is_signature") != Some(true)
            {
                if let Some((name, path)) = node.properties.get_string("name").zip(node.properties.get_string("path")) {
                    let normalized = typescript_module_path(path);
                    module_symbols.entry((name.to_owned(), normalized.to_owned())).or_default().insert(id);
                    if let Some(module) = normalized.strip_suffix("/index") {
                        module_symbols.entry((name.to_owned(), module.to_owned())).or_default().insert(id);
                    }
                }
            }
        }
        let mut edges_to_add: Vec<(codegraph::NodeId, codegraph::NodeId, PropertyMap)> = Vec::new();
        for file_id in file_nodes {
            let language = graph.get_node(file_id).ok()
                .and_then(|n| n.properties.get_string("language").map(str::to_owned));
            if language.as_deref() == Some("python") { continue; }
            let requires_module_evidence = true;
            for props in imports_by_file.get(&file_id).into_iter().flatten() {
                let requested_alias = props.get_string("alias");
                for symbol in props.get_string_list_compat("symbols").unwrap_or_default() {
                    let symbol_id = if requires_module_evidence {
                        props.get_string("resolved_path").and_then(|module| {
                            let candidates = module_symbols.get(&(symbol.clone(), module.to_owned()))?;
                            (candidates.len() == 1).then(|| *candidates.iter().next().unwrap())
                        })
                    } else { symbol_map.get(&symbol).copied() };
                    let Some(symbol_id) = symbol_id else { continue; };
                    let already_linked = if requires_module_evidence {
                        import_bindings.contains(&(file_id, symbol_id, Some(symbol.clone()), requested_alias.map(str::to_owned)))
                    } else { import_pairs.contains(&(file_id, symbol_id)) };
                    if !already_linked {
                        let mut resolved = PropertyMap::new().with("imported_symbol", symbol.as_str())
                            .with("resolved_by", "cross_file_resolution");
                        if requires_module_evidence {
                            if let Some(alias) = requested_alias { resolved = resolved.with("alias", alias); }
                            if let Some(module) = props.get_string("resolved_path") { resolved = resolved.with("resolved_path", module); }
                        }
                        edges_to_add.push((file_id, symbol_id, resolved));
                    }
                }
            }
        }

        // Add the resolved import edges
        for (from_id, to_id, props) in edges_to_add {
            let _ = graph.add_edge(from_id, to_id, EdgeType::Imports, props);
        }

        // Bindings include only the same module/name evidence as the original
        // resolver. Multiple distinct targets stay ambiguous.
        let mut typescript_bindings = codegraph_typescript::ModuleBindingIndex::new(graph);
        let stale_calls: Vec<_> = graph.iter_edges().filter_map(|(id, edge)| {
            if edge.edge_type != EdgeType::Calls || edge.properties.get_string("resolver") != Some("import_binding_v1") { return None; }
            let owner = graph.get_node(edge.source_id).ok()?;
            let path = owner.properties.get_string("path")?;
            if !typescript_bindings.has_module(path) { return None; }
            let binding = edge.properties.get_string("binding")?;
            let at = edge.properties.get_int("call_site_start_byte").map(|b| b as usize);
            (typescript_bindings.resolve_at(path, binding, at) != Some(edge.target_id)).then_some(id)
        }).collect();
        for id in stale_calls { let _ = graph.delete_edge(id); }
        let originals: Vec<_> = graph.iter_nodes().filter_map(|(id, node)| {
            let raw = node.properties.get_string("typescript_original_unresolved_call_sites")?;
            let sites: Vec<serde_json::Value> = serde_json::from_str(raw).ok()?;
            let names: Vec<String> = sites.iter().filter_map(|site| site["callee"].as_str().map(str::to_owned)).collect();
            Some((id, node.properties.clone().with("unresolved_call_sites", raw)
                .with("unresolved_count", sites.len() as i64).with("unresolved_calls", names)))
        }).collect();
        for (id, props) in originals { let _ = graph.update_node_properties(id, props); }
        // prototype sites decided with the facts of the whole repository
        javascript_prototypes::resolve(graph, &mut typescript_bindings);
        if let Err(error) = codegraph_typescript::reconcile_component_templates(graph) {
            tracing::warn!(%error, "Angular template reconciliation failed");
        }
        if let Err(error) = codegraph_typescript::resolve_angular_component_calls(graph) {
            tracing::warn!(%error, "Angular component binding resolution failed");
        }
        // Rust bindings are keyed by the `use` scope too.
        let mut call_bindings: HashMap<(codegraph::NodeId, String, Option<String>), std::collections::HashSet<codegraph::NodeId>> = HashMap::new();
        let mut existing_calls = std::collections::HashSet::new();
        for (_, edge) in graph.iter_edges() {
            if edge.edge_type == EdgeType::Calls {
                existing_calls.insert((edge.source_id, edge.target_id, edge.properties.get_int("call_site_line"),edge.properties.get_string("call_site_id").unwrap_or("").to_owned()));
            }
            if edge.edge_type != EdgeType::Imports { continue; }
            let Ok(target) = graph.get_node(edge.target_id) else { continue; };
            let Some(binding) = edge.properties.get_string("alias").or_else(|| edge.properties.get_string("imported_symbol")) else { continue; };
            if edge.properties.get_string("imported_symbol") == target.properties.get_string("name")
                && target.properties.get_string("path").zip(edge.properties.get_string("resolved_path"))
                    .is_some_and(|(path, module)| typescript_module_matches(path, module)) {
                let scope = edge.properties.get_string("use_scope").map(str::to_owned);
                call_bindings.entry((edge.source_id, binding.to_owned(), scope)).or_default().insert(edge.target_id);
            }
        }

        // Phase 2: Resolve cross-file calls
        // Find all function nodes with unresolved_calls property and resolve them
        let mut call_edges_to_add: Vec<(codegraph::NodeId, codegraph::NodeId, PropertyMap, String)> =
            Vec::new();
        let mut resolved_calls: HashMap<codegraph::NodeId, std::collections::HashSet<String>> = HashMap::new();
        let mut resolved_sites: HashMap<codegraph::NodeId, std::collections::HashSet<String>> = HashMap::new();

        {
            let mut functions = graph.query().node_type(NodeType::Function).execute().unwrap_or_default();
            functions.extend(graph.iter_nodes().filter_map(|(id, node)|
                (node.node_type == NodeType::CodeFile && node.properties.get_string("language") == Some("typescript")).then_some(id)));
            for func_id in functions {
                if let Ok(node) = graph.get_node(func_id) {
                    // COBOL, Dart, Elixir,
                    // Elm, Erlang, Fortran, Groovy, Julia, Kotlin, Lua, Objective-C, OCaml,
                    // Perl, PHP, R, Ruby, Scala, Solidity, Swift, Tcl, Verilog, Zig
                    // and Clojure sites are resolved by their own bindings only.
                    if matches!(node.properties.get_string("language"), Some("python" | "cpp" | "java" | "bash" | "c" | "csharp" | "go" | "clojure" | "cobol" | "dart" | "elixir" | "elm" | "erlang" | "fortran" | "groovy" | "julia" | "kotlin" | "lua" | "objc" | "ocaml" | "perl" | "php" | "r" | "ruby" | "scala" | "solidity" | "swift" | "tcl" | "verilog" | "systemverilog" | "zig")) {
                        continue;
                    }
                    if let Some(unresolved) =
                        node.properties.get_string_list_compat("unresolved_calls")
                    {
                        let call_sites = node.properties.get_string("unresolved_call_sites")
                            .and_then(|sites| serde_json::from_str::<Vec<serde_json::Value>>(sites).ok())
                            .unwrap_or_default();
                        let mut seen = std::collections::HashSet::new();
                        for callee_name in &unresolved {
                            let callee_name = callee_name.as_str();
                            if !seen.insert(callee_name) {
                                continue;
                            }
                            if !callee_name.is_empty() {
                                    let caller_path = node.properties.get_string("path").unwrap_or("");
                                    let caller = files_by_path.get(caller_path);
                                    let requires_import_evidence = true;
                                    // D3b: TS/JS bindings resolve per call site (block scope).
                                    let module_bindings = typescript_bindings.has_module(caller_path);
                                    let fallback = if module_bindings {
                                        None
                                    } else if requires_import_evidence {
                                        caller.and_then(|(file_id, _)| {
                                            let scope = (node.properties.get_string("language") == Some("rust"))
                                                .then(|| node.properties.get_string("lexical_scope").unwrap_or("").to_owned());
                                            let targets = call_bindings.get(&(*file_id, callee_name.to_owned(), scope))?;
                                            (targets.len() == 1).then(|| *targets.iter().next().unwrap())
                                        })
                                    } else {
                                        None
                                    };
                                    let mut site_callees = HashMap::new();
                                    for site in call_sites.iter().filter(|site| site["callee"].as_str() == Some(callee_name)) {
                                        let at = site["startByte"].as_u64().map(|b| b as usize);
                                        let resolved = if module_bindings { typescript_bindings.resolve_at(caller_path, callee_name, at) } else { fallback };
                                        if let Some(id) = resolved { site_callees.insert(at, id); }
                                    }
                                    if site_callees.is_empty() { continue; }
                                    let sites: Vec<_> = call_sites.iter().enumerate().filter_map(|(ordinal,site)| {
                                        let callee_id = *site_callees.get(&site["startByte"].as_u64().map(|b| b as usize))?;
                                        let is_class = module_bindings
                                            && graph.get_node(callee_id).is_ok_and(|n| n.node_type == NodeType::Class);
                                        let eligible=site["callee"].as_str()==Some(callee_name)
                                            && (!is_class || site["kind"].as_str()==Some("new"))
                                            // macro arguments of unproven evaluation and
                                            // `Self::m` values are never resolved calls.
                                            && !matches!(site["reason"].as_str(),Some("indirect"|"shadowed_binding"|"unknown_receiver"|"macro_argument"|"function_reference"))
                                            && site["isDirect"].as_bool()!=Some(false);
                                        // the line of the called name in a chain over several lines
                                        let line=site["nameLine"].as_i64().or(site["line"].as_i64()).filter(|line|*line>0 && *line<=u32::MAX as i64)?;
                                        eligible.then(|| (Some(line),site["callSiteId"].as_str().map(str::to_owned).unwrap_or_else(||format!("{caller_path}:{func_id}:{line}:{callee_name}:{ordinal}")),site.clone(),callee_id))
                                    }).collect();
                                    for (line,site_id,site,callee_id) in sites {
                                        let already_linked = existing_calls.contains(&(func_id, callee_id, line,site_id.clone()));
                                        if already_linked {
                                            resolved_calls.entry(func_id).or_default().insert(callee_name.to_string());
                                            resolved_sites.entry(func_id).or_default().insert(site_id.clone());
                                        } else {
                                            let mut props = PropertyMap::new()
                                                .with("resolver_evidence_version",1i64)
                                                .with("resolution_status","resolved_static")
                                                .with("resolver","import_binding_v1")
                                                .with("binding",callee_name)
                                                .with("call_site_id",site_id)
                                                .with("resolved_by", "cross_file_resolution")
                                                .with("is_direct", "true");
                                            if let Some(line) = line {
                                                props = props.with("call_site_line", line);
                                                if let Some(start) = site["line"].as_i64().filter(|start| *start != line) { props = props.with("call_site_start_line", start); }
                                            }
                                            for (source, destination) in [("startByte","call_site_start_byte"),("endByte","call_site_end_byte"),("endLine","call_site_end_line"),("column","call_site_column"),("endColumn","call_site_end_column"),("calleeStartByte","call_site_callee_start_byte"),("calleeEndByte","call_site_callee_end_byte")] {
                                                if let Some(value) = site[source].as_i64() { props = props.with(destination, value); }
                                            }
                                            if let Some(raw) = site["rawCallee"].as_str() { props = props.with("call_site_callee", raw); }
                                            if let Some(kind) = site["kind"].as_str() { props = props.with("call_site_kind", kind); }
                                            call_edges_to_add.push((func_id, callee_id, props, callee_name.to_string()));
                                        }
                                    }
                            }
                        }
                    }
                }
            }
        }

        // Add the resolved call edges
        let mut resolved_call_count = 0;
        for (from_id, to_id, props, callee_name) in call_edges_to_add {
            let site_id=props.get_string("call_site_id").unwrap_or("").to_owned();
            if graph.add_edge(from_id, to_id, EdgeType::Calls, props).is_ok() {
                resolved_call_count += 1;
                resolved_sites.entry(from_id).or_default().insert(site_id);
                resolved_calls.entry(from_id).or_default().insert(callee_name);
            }
        }
        for (caller_id, resolved) in resolved_calls {
            if let Ok(node) = graph.get_node(caller_id) {
                let remaining_sites:Vec<serde_json::Value>=node.properties.get_string("unresolved_call_sites")
                    .and_then(|s|serde_json::from_str::<Vec<serde_json::Value>>(s).ok()).unwrap_or_default().into_iter().enumerate().filter(|(ordinal,site)| {
                        let Some(name)=site["callee"].as_str() else {return true};
                        let Some(line)=site["line"].as_i64() else {return true};
                        let path=node.properties.get_string("path").unwrap_or("");
                        let site_id=site["callSiteId"].as_str().map(str::to_owned).unwrap_or_else(||format!("{path}:{caller_id}:{line}:{name}:{ordinal}"));
                        !resolved_sites.get(&caller_id).is_some_and(|sites|sites.contains(&site_id))
                    }).map(|(_,site)|site).collect();
                let remaining_names:Vec<String>=node.properties.get_string_list_compat("unresolved_calls").unwrap_or_default()
                    .into_iter().filter(|name|!resolved.contains(name) || remaining_sites.iter().any(|s|s["callee"]==*name)).collect();
                let properties = node.properties.clone()
                    .with("unresolved_count", remaining_names.len().max(remaining_sites.len()) as i64)
                    .with("unresolved_calls", remaining_names)
                    .with("unresolved_call_sites", serde_json::to_string(&remaining_sites).unwrap());
                let _ = graph.update_node_properties(caller_id, properties);
            }
        }

        // an open TS/JS site whose callee's first segment is bound only to an import or
        // `require` of a package outside the repository is classified `external_binding` (never a candidate caller)
        let classify: Vec<(codegraph::NodeId, String)> = graph
            .iter_nodes()
            .filter_map(|(id, n)| {
                let path = n.properties.get_string("path")?;
                if !typescript_bindings.has_module(path) {
                    return None;
                }
                let raw = n.properties.get_string("unresolved_call_sites")?;
                let mut sites: Vec<serde_json::Value> = serde_json::from_str(raw).ok()?;
                let mut changed = false;
                for site in &mut sites {
                    if site.get("receiverClass").is_some()
                        || matches!(site["reason"].as_str(), Some("shadowed_binding" | "unknown_receiver" | "indirect"))
                    {
                        continue;
                    }
                    let Some(callee) = site["callee"].as_str() else { continue };
                    let at = site["startByte"].as_u64().map(|b| b as usize);
                    if let Some(module) = typescript_bindings.external_package(path, callee, at) {
                        site["receiverClass"] = "external_binding".into();
                        site["receiverModule"] = module.into();
                        changed = true;
                    }
                }
                changed.then(|| (id, serde_json::to_string(&sites).unwrap_or_default()))
            })
            .collect();
        for (id, sites) in classify {
            if let Ok(node) = graph.get_node(id) {
                let props = node.properties.clone().with("unresolved_call_sites", sites);
                let _ = graph.update_node_properties(id, props);
            }
        }

        if within("rust") {
            // Rust module paths, re-exports, globs and fn-body `use` scopes.
            rust_bindings::resolve_module_paths(graph);
            // `impl Trait for T` with the trait in another file or crate.
            rust_bindings::resolve_trait_impls(graph);
        }

        if resolved_call_count > 0 {
            tracing::info!(
                "[resolve_cross_file] Phase 2: resolved {} cross-file call edges",
                resolved_call_count
            );
        }
        tracing::info!("[resolve_cross_file] Phase 2 complete: call edges added");

        // Phase 3: Resolve cross-file type references
        // Find function/class nodes with unresolved_type_refs and create References edges
        let mut ref_edges_to_add: Vec<(codegraph::NodeId, codegraph::NodeId, PropertyMap)> =
            Vec::new();

        // TS/JS classes and interfaces are referrers too.
        let mut referrers = graph.query().node_type(NodeType::Function).execute().unwrap_or_default();
        for node_type in [NodeType::Class, NodeType::Interface] {
            referrers.extend(graph.query().node_type(node_type).execute().unwrap_or_default().into_iter().filter(|id| {
                graph.get_node(*id).ok().and_then(|n| n.properties.get_string("path")).is_some_and(|p| typescript_bindings.has_module(p))
            }));
        }
        {
            for func_id in referrers {
                if let Ok(node) = graph.get_node(func_id) {
                    // Rust types resolve only through declared modules.
                    if matches!(node.properties.get_string("language"), Some("python" | "cpp" | "go" | "rust")) {
                        continue;
                    }
                    if let Some(unresolved) = node
                        .properties
                        .get_string_list_compat("unresolved_type_refs")
                    {
                        // TS/JS types only through original imports.
                        let typescript_path = node.properties.get_string("path")
                            .filter(|path| typescript_bindings.has_module(path));
                        for type_name in &unresolved {
                            let type_name = type_name.as_str();
                            let type_id = match typescript_path {
                                Some(path) => typescript_bindings.resolve_type(path, type_name),
                                None => symbol_map.get(type_name).copied(),
                            };
                            if let Some(type_id) = type_id {
                                let already_linked = graph
                                    .get_edges_between(func_id, type_id)
                                    .map(|edges| {
                                        edges.iter().any(|e| {
                                            graph
                                                .get_edge(*e)
                                                .map(|edge| edge.edge_type == EdgeType::References)
                                                .unwrap_or(false)
                                        })
                                    })
                                    .unwrap_or(false);

                                if !already_linked {
                                    let props = PropertyMap::new()
                                        .with("resolved_by", "cross_file_resolution");
                                    ref_edges_to_add.push((func_id, type_id, props));
                                }
                            }
                        }
                    }
                }
            }
        }

        // Add the resolved type reference edges
        for (from_id, to_id, props) in ref_edges_to_add {
            let _ = graph.add_edge(from_id, to_id, EdgeType::References, props);
        }

        resolve_typescript_supertypes(graph, &typescript_bindings);
        resolve_typescript_decorators(graph, &mut typescript_bindings);
        // method calls on receivers of a proven class, after the `extends` edges
        typescript_receivers::resolve(graph, &mut typescript_bindings);
        // the common type-flow pass, after every language resolver, on the sites they left open
        // the shared phases above always write the TypeScript sites again
        type_flow::resolve_within(graph, |language| resolver_group(language).is_none_or(|group| group == "typescript" || within(group)));
        function_values::convert(graph, before, in_scope);
        held_functions::resolve(graph, in_scope);
    }
}

/// the languages whose resolvers read each other's nodes (the JVM languages, the C family with
/// Swift, Erlang and Elixir, TypeScript and JavaScript, Cargo manifests with Rust). None: resolve everything.
fn resolver_group(language: &str) -> Option<&'static str> {
    Some(match language {
        "rust" | "toml" => "rust",
        "c" | "cpp" | "objc" | "swift" => "c",
        "java" | "kotlin" | "scala" | "groovy" | "clojure" => "jvm",
        "erlang" | "elixir" => "beam",
        "typescript" | "javascript" | "tsx" | "jsx" => "typescript",
        "verilog" | "systemverilog" => "verilog",
        "python" => "python",
        "csharp" => "csharp",
        "go" => "go",
        "dart" => "dart",
        "php" => "php",
        "ruby" => "ruby",
        "lua" => "lua",
        "perl" => "perl",
        "r" => "r",
        "julia" => "julia",
        "ocaml" => "ocaml",
        "haskell" => "haskell",
        "elm" => "elm",
        "fortran" => "fortran",
        "cobol" => "cobol",
        "tcl" => "tcl",
        "solidity" => "solidity",
        "zig" => "zig",
        "bash" => "bash",
        "hcl" => "hcl",
        _ => return None,
    })
}

/// TypeScript/JavaScript: every
/// decorator use (`annotation_uses` of a class, method, function, field or parameter) is resolved as the value its
/// callee names in the owner's module (imports, exports, module locals): `References` owner → the repository
/// declaration (`typescript_decorator_v1`, `binding`, `annotated_elements`). Recomputed on every run.
fn resolve_typescript_decorators(graph: &mut CodeGraph, bindings: &mut codegraph_typescript::ModuleBindingIndex) {
    use codegraph::{EdgeType, PropertyMap};
    const RESOLVER: &str = "typescript_decorator_v1";
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let owners: Vec<(codegraph::NodeId, String, String)> = graph
        .iter_nodes()
        .filter(|(_, n)| matches!(n.properties.get_string("language"), Some("typescript" | "javascript")))
        .filter_map(|(id, n)| Some((id, n.properties.get_string("path")?.to_owned(), n.properties.get_string("annotation_uses")?.to_owned())))
        .collect();
    // module-level declarations of each file by name (a decorator defined in the same module)
    let mut locals: HashMap<(String, String), Vec<codegraph::NodeId>> = HashMap::new();
    for (id, n) in graph.iter_nodes() {
        if !matches!(n.properties.get_string("language"), Some("typescript" | "javascript"))
            || !matches!(n.node_type, codegraph::NodeType::Function | codegraph::NodeType::Class)
            || n.properties.contains_key("parent_class")
        {
            continue;
        }
        if let (Some(path), Some(name)) = (n.properties.get_string("path"), n.properties.get_string("name")) {
            locals.entry((path.to_owned(), name.to_owned())).or_default().push(id);
        }
    }
    let mut edges: std::collections::BTreeMap<(codegraph::NodeId, codegraph::NodeId), (String, std::collections::BTreeSet<String>)> =
        std::collections::BTreeMap::new();
    for (owner, path, raw) in owners {
        if !bindings.has_module(&path) {
            continue;
        }
        for u in serde_json::from_str::<Vec<serde_json::Value>>(&raw).unwrap_or_default() {
            let (Some(text), Some(element)) = (u["annotation"].as_str(), u["element"].as_str()) else { continue };
            let name = annotation_bindings::callee(text);
            if name.is_empty() {
                continue;
            }
            let local = match locals.get(&(path.clone(), name.clone())).map(Vec::as_slice) {
                Some([one]) if !name.contains('.') => Some(*one),
                _ => None,
            };
            if let Some(target) = bindings.resolve(&path, &name).or(local).filter(|t| *t != owner) {
                edges.entry((owner, target)).or_insert_with(|| (name.clone(), Default::default())).1.insert(element.to_owned());
            }
        }
    }
    for ((from, to), (name, elements)) in edges {
        let props = PropertyMap::new()
            .with("resolver", RESOLVER)
            .with("resolved_by", RESOLVER)
            .with("resolution_status", "resolved_static")
            .with("binding", name)
            .with("annotated_elements", elements.into_iter().collect::<Vec<String>>());
        let _ = graph.add_edge(from, to, EdgeType::References, props);
    }
}

/// TS/JS `extends`/`implements` names a file does not declare
/// (`unresolved_supertypes`) resolve only through the original imports and (type) exports
/// unique target only. Edges made here are re-proven on every run:
/// one whose import no longer proves its target is removed; existing edges are not duplicated.
fn resolve_typescript_supertypes(
    graph: &mut CodeGraph,
    bindings: &codegraph_typescript::ModuleBindingIndex,
) {
    use codegraph::{EdgeType, NodeType, PropertyMap};
    const RESOLVER: &str = "typescript_import_type_v1";
    let resolve = |path: &str, name: &str| {
        if name.contains('.') {
            bindings.resolve_namespace_type(path, name)
        } else {
            bindings.resolve_type(path, name)
        }
    };
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| {
            matches!(e.edge_type, EdgeType::Extends | EdgeType::Implements)
                && e.properties.get_string("resolver") == Some(RESOLVER)
        })
        .filter_map(|(id, e)| {
            let path = graph.get_node(e.source_id).ok()?.properties.get_string("path")?.to_owned();
            let binding = e.properties.get_string("binding")?;
            (resolve(&path, binding) != Some(e.target_id)).then_some(id)
        })
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let mut to_add = Vec::new();
    for (id, node) in graph.iter_nodes() {
        if !matches!(node.node_type, NodeType::Class | NodeType::Interface) {
            continue;
        }
        let (Some(raw), Some(path)) = (
            node.properties.get_string("unresolved_supertypes"),
            node.properties.get_string("path"),
        ) else {
            continue;
        };
        if !bindings.has_module(path) {
            continue;
        }
        for pending in serde_json::from_str::<Vec<serde_json::Value>>(raw).unwrap_or_default() {
            let (Some(name), Some(kind)) = (pending["name"].as_str(), pending["kind"].as_str()) else {
                continue;
            };
            let edge_type = match kind {
                "extends" => EdgeType::Extends,
                "implements" => EdgeType::Implements,
                _ => continue,
            };
            if let Some(target) = resolve(path, name).filter(|t| *t != id) {
                let props = PropertyMap::new()
                    .with("order", pending["order"].as_i64().unwrap_or(0))
                    .with("resolver", RESOLVER)
                    .with("binding", name.to_owned())
                    .with("resolved_by", "cross_file_resolution");
                to_add.push((id, target, edge_type, props));
            }
        }
    }
    for (from, to, edge_type, props) in to_add {
        let exists = graph.get_edges_between(from, to).is_ok_and(|edges| {
            edges.iter().any(|e| graph.get_edge(*e).is_ok_and(|edge| edge.edge_type == edge_type))
        });
        if !exists {
            let _ = graph.add_edge(from, to, edge_type, props);
        }
    }
}

/// Weight a symbol for deduplication: prefer non-stub implementations.
/// Returns a score based on complexity and line count — stubs (empty body,
/// single-line return) get low scores, real implementations get high scores.
fn symbol_weight(graph: &codegraph::CodeGraph, node_id: codegraph::NodeId) -> u32 {
    let node = match graph.get_node(node_id) {
        Ok(n) => n,
        Err(_) => return 0,
    };
    let complexity = node.properties.get_int("complexity").unwrap_or(1) as u32;
    let lines = {
        let start = node.properties.get_int("line_start").unwrap_or(0) as u32;
        let end = node.properties.get_int("line_end").unwrap_or(0) as u32;
        end.saturating_sub(start) + 1
    };
    // Complexity is the primary signal, lines break ties
    complexity * 100 + lines
}

/// Result of a batch update operation.
pub struct BatchUpdateResult {
    pub succeeded: Vec<(PathBuf, codegraph_parser_api::FileInfo)>,
    pub failed: Vec<(PathBuf, String)>,
}

impl BatchUpdateResult {
    /// Check if all files were updated successfully.
    pub fn all_succeeded(&self) -> bool {
        self.failed.is_empty()
    }

    /// Get the success rate.
    pub fn success_rate(&self) -> f64 {
        let total = self.succeeded.len() + self.failed.len();
        if total == 0 {
            1.0
        } else {
            self.succeeded.len() as f64 / total as f64
        }
    }
}

#[path="rust_bindings.rs"]
mod rust_bindings;
#[path="cobol_bindings.rs"]
mod cobol_bindings;
#[path="clojure_bindings.rs"]
mod clojure_bindings;
#[path="c_bindings.rs"]
mod c_bindings;
// the types of generated protobuf code
#[path = "proto_types.rs"]
mod proto_types;
#[path = "proto_cpp.rs"]
mod proto_cpp;
#[path = "proto_static.rs"]
mod proto_static;
#[path = "cpp_library.rs"]
mod cpp_library;
#[path="cpp_bindings.rs"]
pub(crate) mod cpp_bindings;
#[path="csharp_bindings.rs"]
mod csharp_bindings;
#[path="dart_bindings.rs"]
mod dart_bindings;
#[path="elixir_bindings.rs"]
mod elixir_bindings;
#[path="elm_bindings.rs"]
mod elm_bindings;
#[path="erlang_bindings.rs"]
mod erlang_bindings;
#[path="go_bindings.rs"]
mod go_bindings;
#[path = "function_values.rs"]
pub(crate) mod function_values;
#[path = "held_functions.rs"]
mod held_functions;
#[path="fortran_bindings.rs"]
mod fortran_bindings;
#[path="groovy_bindings.rs"]
mod groovy_bindings;
#[path="haskell_bindings.rs"]
mod haskell_bindings;
#[path="java_bindings.rs"]
mod java_bindings;
#[path="annotation_bindings.rs"]
mod annotation_bindings;
#[path="cfamily_attribute_bindings.rs"]
mod cfamily_attribute_bindings;
#[path="hcl_bindings.rs"]
mod hcl_bindings;
#[path="julia_bindings.rs"]
mod julia_bindings;
#[path="kotlin_bindings.rs"]
mod kotlin_bindings;
#[path="lua_bindings.rs"]
mod lua_bindings;
#[path="objc_bindings.rs"]
mod objc_bindings;
#[path="script_flow/mod.rs"]
pub(crate) mod script_flow;
#[path="type_flow.rs"]
pub(crate) mod type_flow;
#[path="ocaml_bindings.rs"]
mod ocaml_bindings;
#[path="ocaml_dune.rs"]
mod ocaml_dune;
#[path="perl_bindings.rs"]
mod perl_bindings;
#[path="php_bindings.rs"]
mod php_bindings;
#[path="r_bindings.rs"]
mod r_bindings;
#[path="ruby_bindings.rs"]
pub(crate) mod ruby_bindings;
#[path="scala_bindings.rs"]
mod scala_bindings;
#[path="solidity_bindings.rs"]
mod solidity_bindings;
#[path="swift_bindings.rs"]
pub(crate) mod swift_bindings;
#[path="tcl_bindings.rs"]
mod tcl_bindings;
#[path="bash_bindings.rs"]
mod bash_bindings;
#[path="toml_bindings.rs"]
mod toml_bindings;
#[path="javascript_prototypes.rs"]
mod javascript_prototypes;
#[path="typescript_receivers.rs"]
mod typescript_receivers;
#[path="verilog_bindings.rs"]
mod verilog_bindings;
#[path="zig_bindings.rs"]
mod zig_bindings;

fn typescript_module_path(path: &str) -> &str {
    [".d.mts", ".d.cts", ".d.ts", ".mts", ".cts", ".mjs", ".cjs", ".tsx", ".ts", ".jsx", ".js"]
        .iter().find_map(|extension| path.strip_suffix(extension)).unwrap_or(path)
}

fn typescript_module_matches(path: &str, module: &str) -> bool {
    let normalized = typescript_module_path(path);
    normalized == module || normalized.strip_suffix("/index") == Some(module)
}

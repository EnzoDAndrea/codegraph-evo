// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces ignore-file handling with an Excludes type, adds
//   source walking with size limits, file-content-aware parser selection and operational-path checks, and extends
//   tests.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Shared indexer — used by both MCP and LSP backends.
//!
//! Provides hash-based incremental indexing, configurable directory exclusions,
//! and cross-file import resolution. Persists file hashes via [`IndexState`] so
//! unchanged files are skipped across server restarts.

use crate::index_state::IndexState;
use crate::parser_registry::ParserRegistry;
use crate::watcher::GraphUpdater;
use codegraph::CodeGraph;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

/// Configuration for a single indexing run.
#[derive(Debug, Clone)]
pub struct IndexConfig {
    /// Directory names to always skip (e.g. `node_modules`, `target`).
    pub exclude_dirs: Vec<String>,
    /// Glob patterns for additional exclusions (user-configured).
    pub exclude_patterns: Vec<String>,
    /// Maximum file size in bytes. Files larger than this are skipped.
    pub max_file_size_bytes: u64,
    /// Maximum recursion depth for directory traversal.
    pub max_depth: u32,
    /// Maximum number of files to index in a single run.
    pub max_files: usize,
}

/// the largest file that is indexed by default, and the largest that every pass
/// and every search reads again.
pub(crate) const MAX_SOURCE_BYTES: u64 = 4 * 1024 * 1024;

impl Default for IndexConfig {
    fn default() -> Self {
        Self {
            exclude_dirs: Self::default_exclude_dirs(),
            exclude_patterns: Self::default_exclude_patterns(),
            max_file_size_bytes: MAX_SOURCE_BYTES,
            max_depth: 20,
            max_files: 5_000,
        }
    }
}

impl IndexConfig {
    /// The hardcoded list of directories that are always excluded.
    ///
    /// Three categories:
    /// 1. **Build / dependency / cache dirs** — never source code, dragging them
    ///    through tree-sitter wastes cycles. Indexer-runaway protection
    ///    (see workspace_indexer_embedding_runaway memory note: codegraph-pro
    ///    MCP startup spinning fastembed/ONNX for 30+ min on large workspaces).
    /// 2. **IDE / tooling state** — ephemeral, churns frequently, no semantic
    ///    value for code intelligence.
    /// 3. **Sensitive credential dirs** — `~/.aws`, `~/.ssh` etc. A user who
    ///    accidentally indexes their home dir (or a project rooted inside it)
    ///    should not have those embedded into graph.db. Defense in depth on
    ///    top of the per-extension secret skip in `default_exclude_patterns`.
    pub fn default_exclude_dirs() -> Vec<String> {
        [
            // Generic build / artifact dirs
            "node_modules",
            "target",
            "dist",
            "build",
            "out",
            "coverage",
            "htmlcov",
            "results",
            "logs",
            "tmp",
            // VCS / SCM metadata
            ".git",
            // Python tooling
            "__pycache__",
            "vendor",
            ".venv",
            "venv",
            ".tox",
            ".pytest_cache",
            ".mypy_cache",
            ".ruff_cache",
            ".eggs",
            // Node / JS tooling
            ".next",
            ".nuxt",
            ".svelte-kit",
            ".parcel-cache",
            ".npm",
            ".yarn",
            ".pnpm-store",
            ".cache",
            // Rust / Ruby / Java / Gradle
            ".cargo",
            ".bundle",
            ".gradle",
            ".kotlin",
            // Apple / iOS
            "DerivedData",
            "Pods",
            "xcuserdata",
            // CMake out-of-source build dirs
            "cmake-build-debug",
            "cmake-build-release",
            // Test / benchmark / example / binary-output dirs
            "benches",
            "examples",
            "fixtures",
            "cases",
            "bin",
            // IDE state
            ".idea",
            ".vscode-test",
            ".fleet",
            // Infrastructure-as-code state
            ".terraform",
            ".terragrunt-cache",
            ".serverless",
            // Sensitive credential / config dirs — never code, often secret
            ".aws",
            ".ssh",
            ".gnupg",
            ".kube",
            ".docker",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect()
    }

    /// Built-in glob patterns for files we should never index — binary
    /// archives, prebuilt artifacts, OS metadata. These shapes are
    /// near-universally non-source and dragging them through tree-sitter
    /// + embedding wastes cycles. Bounty 2026-05-03: a `bounty/` workspace
    /// containing thousands of `.tar.gz` / `.deb` proof bundles caused a
    /// 4.3 GB / 644% CPU runaway during initial embedding because the
    /// indexer didn't filter binary file extensions.
    pub fn default_exclude_patterns() -> Vec<String> {
        [
            // Archives / packaged artifacts
            "**/*.tar.gz",
            "**/*.tar.bz2",
            "**/*.tar.xz",
            "**/*.tgz",
            "**/*.tbz2",
            "**/*.zip",
            "**/*.7z",
            "**/*.rar",
            "**/*.deb",
            "**/*.rpm",
            "**/*.pkg",
            "**/*.dmg",
            "**/*.iso",
            "**/*.img",
            // Compiled / native binaries
            "**/*.exe",
            "**/*.dll",
            "**/*.so",
            "**/*.dylib",
            "**/*.bin",
            "**/*.o",
            "**/*.a",
            "**/*.lib",
            "**/*.obj",
            "**/*.pdb",
            // Compiled bytecode (already in __pycache__/ etc. but glob covers stragglers)
            "**/*.pyc",
            "**/*.pyo",
            "**/*.class",
            "**/*.jar",
            "**/*.war",
            // Disk images / proof bundles
            "**/*.qcow2",
            "**/*.vmdk",
            "**/*.vdi",
            "**/*.vhd",
            // Office / PDF / media (not code)
            "**/*.pdf",
            "**/*.docx",
            "**/*.xlsx",
            "**/*.pptx",
            "**/*.png",
            "**/*.jpg",
            "**/*.jpeg",
            "**/*.gif",
            "**/*.bmp",
            "**/*.svg",
            "**/*.mp3",
            "**/*.mp4",
            "**/*.mov",
            "**/*.avi",
            "**/*.webm",
            // OS metadata
            "**/.DS_Store",
            "**/Thumbs.db",
            // Misc bulky non-source
            "**/*.sqlite",
            "**/*.db",
            "**/*.lock",
            // Package artifacts
            "**/*.vsix",
            "**/*.tgz",
            "**/*.whl",
            "**/*.gem",
            "**/*.nupkg",
            // Vendored tree-sitter parser sources (generated C, not user code).
            // Two globs needed: one matches the dir itself so it's skipped
            // during directory walk, the other matches files inside it.
            "**/tree-sitter-*-src",
            "**/tree-sitter-*-src/**",
            // Cryptographic material — never code; never want this content
            // either parsed OR embedded into graph.db. Coverage:
            //   - Private keys: PEM / DER / PKCS#12 / PKCS#8 / OpenSSH
            //   - Certificates: PEM / DER / certificate bundles
            //   - PGP / GPG keyrings + ASCII-armored signatures
            //   - Password databases (KeePass)
            //   - Web-auth artifacts (htpasswd, netrc)
            //   - SSH key filenames per OpenSSH convention
            //   - Terraform state (contains secrets after apply)
            "**/*.pem",
            "**/*.key",
            "**/*.priv",
            "**/*.privkey",
            "**/*.p12",
            "**/*.pfx",
            "**/*.crt",
            "**/*.cer",
            "**/*.der",
            "**/*.gpg",
            "**/*.asc",
            "**/*.kdb",
            "**/*.kdbx",
            "**/.htpasswd",
            "**/.netrc",
            "**/id_rsa",
            "**/id_rsa.pub",
            "**/id_ed25519",
            "**/id_ed25519.pub",
            "**/id_dsa",
            "**/id_ecdsa",
            "**/known_hosts",
            "**/authorized_keys",
            "**/*.tfstate",
            "**/*.tfstate.backup",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect()
    }

    /// Build a `GlobSet` from `exclude_patterns`.
    pub(crate) fn build_exclude_set(&self) -> globset::GlobSet {
        Self::glob_set(self.exclude_patterns.iter().map(String::as_str))
    }

    /// the globs that exclude a directory: every configured glob except
    /// the built-in file shapes (`**/*.bin` must not skip a `.bin/` of scripts); the built-in
    /// directory glob `**/tree-sitter-*-src` stays.
    pub(crate) fn build_dir_exclude_set(&self) -> globset::GlobSet {
        let file_shapes: std::collections::HashSet<String> = Self::default_exclude_patterns()
            .into_iter()
            .filter(|p| p != "**/tree-sitter-*-src")
            .collect();
        // `build/` is the directory `build`
        Self::glob_set(self.exclude_patterns.iter().filter(|p| !file_shapes.contains(*p)).map(|p| p.trim_end_matches('/')).filter(|p| !p.is_empty()))
    }

    fn glob_set<'a>(patterns: impl Iterator<Item = &'a str>) -> globset::GlobSet {
        let mut builder = globset::GlobSetBuilder::new();
        for pattern in patterns {
            match globset::Glob::new(pattern) {
                Ok(g) => {
                    builder.add(g);
                }
                Err(e) => {
                    tracing::warn!("Invalid exclude pattern '{}': {}", pattern, e);
                }
            }
        }
        builder.build().unwrap_or_else(|e| {
            tracing::warn!("Failed to build exclude GlobSet: {}", e);
            globset::GlobSet::empty()
        })
    }
}

/// what a set of patterns keeps out of the index, below the directory the patterns are written for.
#[derive(Clone)]
pub(crate) struct Excludes {
    root: PathBuf,
    files: globset::GlobSet,
    dirs: globset::GlobSet,
}

impl Excludes {
    fn new(config: &IndexConfig, root: &Path) -> Self {
        Self { root: root.to_path_buf(), files: config.build_exclude_set(), dirs: config.build_dir_exclude_set() }
    }

    /// The `.codegraphignore` of a directory: one pattern per line, `#` for comments, blank lines ignored. Not a full
    /// gitignore parser: no `!`, and a leading `/` has no meaning. A file that cannot be read is logged and ignored.
    fn of_ignore_file(root: &Path) -> Option<Self> {
        let path = root.join(".codegraphignore");
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!("Failed to read {}: {}", path.display(), e);
                }
                return None;
            }
        };
        let patterns: Vec<String> = content.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_owned).collect();
        if patterns.is_empty() {
            return None;
        }
        tracing::info!("Loaded {} patterns from {}", patterns.len(), path.display());
        Some(Self::new(&IndexConfig { exclude_patterns: patterns, ..IndexConfig::default() }, root))
    }

    /// The ignore files that hold below the folders. in a root the manager publishes into, each
    /// repository has its own.
    pub(crate) fn ignore_files(folders: &[PathBuf]) -> Vec<Self> {
        let mut found = Vec::new();
        for folder in folders {
            found.extend(Self::of_ignore_file(folder));
            if managed_projects_root(folder) {
                let repositories = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path());
                found.extend(repositories.filter(|path| path.is_dir()).filter_map(|path| Self::of_ignore_file(&path)));
            }
        }
        found
    }

    /// A pattern is compared with the name, with the path from the root of the patterns and with the whole path.
    fn skips(&self, path: &Path, dir: bool) -> bool {
        let set = if dir { &self.dirs } else { &self.files };
        set.is_match(path)
            || path.file_name().is_some_and(|name| set.is_match(name))
            || path.strip_prefix(&self.root).is_ok_and(|relative| set.is_match(relative))
    }

    /// The file is kept out, by itself or with a directory above it.
    pub(crate) fn covers(&self, file: &Path) -> bool {
        let Ok(relative) = file.strip_prefix(&self.root) else { return false };
        let mut above = self.root.clone();
        for part in relative.parent().into_iter().flat_map(Path::components) {
            above.push(part);
            if self.skips(&above, true) {
                return true;
            }
        }
        self.skips(file, false)
    }
}

/// a projects root the manager publishes into: a
/// workspace directory holds the publish manifest `.codegraph-publish.json` (the marker freshness
/// uses too; `.publish.lock` is not one, the engine creates it in any workspace). Its root-level
/// dot directories are operational (sync/upload staging `.staging/<repositoryId>/<job>-<attempt>` — which after a
/// publication holds the previous tree for recovery —, `.uploads`, `.incoming`, publish probes):
/// they are never sources of the served generation, whose snapshot copies the non-dot workspace
/// directories only. Directories with a leading dot inside a workspace stay sources.
pub(crate) fn managed_projects_root(root: &Path) -> bool {
    std::fs::read_dir(root).into_iter().flatten().flatten().any(|entry| {
        let path = entry.path();
        !entry.file_name().to_string_lossy().starts_with('.')
            && path.is_dir()
            && std::fs::symlink_metadata(path.join(".codegraph-publish.json")).is_ok()
    })
}

/// `path` lies in an operational directory of the managed root `root`.
pub(crate) fn is_operational_path(path: &Path, root: &Path) -> bool {
    path.strip_prefix(root).ok()
        .and_then(|relative| relative.components().next())
        .is_some_and(|first| first.as_os_str().to_string_lossy().starts_with('.'))
        && path.components().count() > root.components().count() + 1
}

/// Result of an indexing run.
#[derive(Debug, Clone, Default)]
pub struct IndexResult {
    pub interrupted: bool,
    /// Total files encountered (parsed + skipped).
    pub total_files: usize,
    /// Files that were actually parsed (new or changed).
    pub files_parsed: usize,
    /// Files skipped because their content hash was unchanged.
    pub files_skipped: usize,
    /// Per-language file counts (key: parser's `language()` string).
    /// Used for `index.languageBreakdown` telemetry so we know which
    /// parsers are actually exercised on real workspaces. Counts include
    /// both parsed and hash-skipped files (all files the parser claimed).
    pub by_language: std::collections::HashMap<String, usize>,
    /// Per-language parser error counts. A parser error here means the
    /// tree-sitter parse step itself failed — distinct from "no files
    /// of this language found." Drives parser-quality prioritization.
    pub parser_errors_by_language: std::collections::HashMap<String, usize>,
    /// files their parser rejects for syntax, indexed as a
    /// CodeFile `parse_status: syntax_error` without symbols (language -> paths, sorted).
    /// Not parser errors: the index goes on.
    pub syntax_error_files: std::collections::BTreeMap<String, Vec<PathBuf>>,
}

/// Files seen, parsed and unchanged; files and errors by language.
type DirectoryResult = (
    usize,
    usize,
    usize,
    std::collections::HashMap<String, usize>,
    std::collections::HashMap<String, usize>,
);

/// Shared indexer for walking directories, hashing files, and parsing them
/// into a [`CodeGraph`].
pub struct Indexer {
    parsers: Arc<ParserRegistry>,
    index_state: Arc<Mutex<IndexState>>,
}

impl Indexer {
    /// Create a new indexer backed by the given parser registry and index state.
    pub fn new(parsers: Arc<ParserRegistry>, index_state: Arc<Mutex<IndexState>>) -> Self {
        Self {
            parsers,
            index_state,
        }
    }

    /// Compute a fast content hash (FNV-1a 64-bit).
    pub fn hash_content(content: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf29ce484222325;
        for &byte in content {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash
    }

    /// Index all workspace folders, resolve cross-file imports, and persist
    /// index state.
    ///
    /// This is the main entry-point for full (re-)indexing.
    pub async fn index_workspace(
        &self,
        graph: &Arc<RwLock<CodeGraph>>,
        folders: &[PathBuf],
        config: &IndexConfig,
    ) -> IndexResult {
        // Crash-phase breadcrumb: parsing runs native tree-sitter grammars over
        // arbitrary source — the leading suspect for the remaining win32
        // 0xC0000005 startup crashes. Shared by the MCP and LSP backends, so
        // this one guard tags every parse pass. Resets to `serving` on return.
        let _phase = crate::crash_phase::enter("index_parse");
        let source_revision_before = IndexState::capture_workspaces(folders);
        // reload `.gitattributes` overrides for this pass.
        self.parsers.set_workspace_roots(folders);
        let mut result = IndexResult::default();

        // Publication replacement may delete files without generating watcher events.
        // sources of operational directories of a managed root (an
        // earlier index or a reused generation may hold them) leave the graph and the index state;
        // the files on disk are untouched (scope correction, not deletion).
        let managed: Vec<&PathBuf> = folders.iter().filter(|f| managed_projects_root(f)).collect();
        let operational = |path: &Path| managed.iter().any(|root| is_operational_path(path, root));
        // so do the files that a `.codegraphignore` keeps out now.
        let ignored = Excludes::ignore_files(folders);
        let out = |path: &Path| operational(path) || ignored.iter().any(|rules| rules.covers(path));
        let mut gone: std::collections::HashSet<PathBuf> = self.index_state.lock().await.all_hashes().keys()
            .filter(|path| !path.is_file() || out(path)).cloned().collect();
        if !managed.is_empty() || !ignored.is_empty() {
            let graph = graph.read().await;
            for (_, node) in graph.iter_nodes() {
                if node.node_type == codegraph::NodeType::CodeFile {
                    if let Some(path) = node.properties.get_string("path").map(PathBuf::from) {
                        if out(&path) {
                            gone.insert(path);
                        }
                    }
                }
            }
        }
        if crate::index_operation::quiesce_pending() {
            result.interrupted = true;
            return result;
        }
        if !gone.is_empty() {
            let mut graph = graph.write().await;
            for node in crate::watcher::FileWatcher::nodes_owned_by(&graph, &gone) {
                let _ = graph.delete_node(node);
            }
            drop(graph);
            let mut state = self.index_state.lock().await;
            for path in &gone {
                state.remove(path);
            }
        }

        self.index_sources(graph, folders, config, &mut result).await;

        if crate::index_operation::quiesce_pending() {
            result.interrupted = true;
            return result;
        }

        // all files are read; what follows works on the whole graph and has no count
        crate::index_observation::phase("linking", None);
        // Resolve cross-file imports
        {
            let mut g = graph.write().await;
            GraphUpdater::resolve_cross_file_imports(&mut g);
        }

        // the CodeFiles of rejected sources under these folders
        {
            let g = graph.read().await;
            for (_, node) in g.iter_nodes() {
                if node.node_type == codegraph::NodeType::CodeFile
                    && node.properties.get_string("parse_status") == Some("syntax_error")
                {
                    let path = PathBuf::from(node.properties.get_string("path").unwrap_or(""));
                    if folders.iter().any(|folder| path.starts_with(folder)) {
                        let language = node.properties.get_string("language").unwrap_or("unknown").to_string();
                        result.syntax_error_files.entry(language).or_default().push(path);
                    }
                }
            }
            result.syntax_error_files.values_mut().for_each(|paths| paths.sort());
        }

        // Detect runtime dependencies
        {
            let mut g = graph.write().await;
            let routes = crate::runtime_deps::detect_route_handlers(&mut g);
            let clients = crate::runtime_deps::detect_http_client_calls(&mut g);
            if routes > 0 || clients > 0 {
                let edges = crate::runtime_deps::create_runtime_call_edges(&mut g);
                tracing::info!(
                    "Runtime deps: {} routes, {} clients, {} edges",
                    routes,
                    clients,
                    edges
                );
            }
        }

        // Persist index state
        {
            if crate::index_operation::quiesce_pending() {
                result.interrupted = true;
                return result;
            }
            let mut state = self.index_state.lock().await;
            state.mark_indexed(source_revision_before);
            state.save();
        }

        result
    }

    /// Read the sources of the folders; how many they are is known before the first.
    async fn index_sources(
        &self,
        graph: &Arc<RwLock<CodeGraph>>,
        folders: &[PathBuf],
        config: &IndexConfig,
        result: &mut IndexResult,
    ) {
        let counter = std::sync::atomic::AtomicUsize::new(0);
        let mut sources = Vec::new();
        for folder in folders {
            if crate::index_operation::quiesce_pending() { break; }
            sources.push(self.source_files(folder, config));
        }
        let found: usize = sources.iter().map(Vec::len).sum();
        crate::index_observation::total(found.min(config.max_files));
        for files in sources {
            if crate::index_operation::quiesce_pending() { break; }
            let (total, parsed, skipped, by_lang, parser_errors) =
                self.index_files(graph, files, config, &counter).await;
            result.total_files += total;
            result.files_parsed += parsed;
            result.files_skipped += skipped;
            for (lang, count) in by_lang {
                *result.by_language.entry(lang).or_insert(0) += count;
            }
            for (lang, count) in parser_errors {
                *result.parser_errors_by_language.entry(lang).or_insert(0) += count;
            }
        }
    }

    /// The sources below a directory with their languages, in the order in which they are indexed.
    ///
    /// known before the first is read, so that the progress has a total.
    pub fn source_files(&self, dir: &Path, config: &IndexConfig) -> Vec<(PathBuf, String)> {
        let mut files = Vec::new();
        // Each folder has its own `.codegraphignore`, which says nothing about the others.
        let excludes: Vec<Excludes> = [Some(Excludes::new(config, dir)), Excludes::of_ignore_file(dir)].into_iter().flatten().collect();
        self.walk_sources(dir, config, &excludes, 0, &mut files);
        files
    }

    fn walk_sources(
        &self,
        dir: &Path,
        config: &IndexConfig,
        excludes: &[Excludes],
        depth: u32,
        files: &mut Vec<(PathBuf, String)>,
    ) {
        if depth > config.max_depth {
            tracing::warn!("Skipping {:?}: exceeded max indexing depth of {}", dir, config.max_depth);
            return;
        }
        tracing::debug!("Scanning directory: {:?}", dir);

        // only the workspaces of a managed projects root are sources.
        let managed_root = depth == 0 && managed_projects_root(dir);
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) => {
                tracing::warn!("Cannot read directory {:?}: {}", dir, e);
                return;
            }
        };

        for path in entries.flatten().map(|entry| entry.path()) {
            if crate::index_operation::quiesce_pending() {
                return;
            }
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if path.is_dir() {
                if managed_root && name.starts_with('.') {
                    tracing::debug!("Skipping {:?}: operational directory of a managed projects root", path);
                    continue;
                }
                // Skip hardcoded exclude directories
                if config.exclude_dirs.iter().any(|e| e == &name) {
                    continue;
                }
                // Skip directories matching user-configured exclude globs
                if excludes.iter().any(|rules| rules.skips(&path, true)) {
                    tracing::info!("Skipping {:?}: matched exclude pattern", path);
                    continue;
                }
                // a published repository has its own `.codegraphignore`
                if let Some(own) = managed_root.then(|| Excludes::of_ignore_file(&path)).flatten() {
                    let excludes: Vec<Excludes> = excludes.iter().cloned().chain([own]).collect();
                    self.walk_sources(&path, config, &excludes, depth + 1, files);
                } else {
                    self.walk_sources(&path, config, excludes, depth + 1, files);
                }
            } else if path.is_file() {
                // a leading dot hides files only. Dot directories
                // are project sources unless configured (VCS, caches, credentials) above.
                if name.starts_with('.') || excludes.iter().any(|rules| rules.skips(&path, false)) {
                    continue;
                }
                // Skip files that exceed the configurable size limit
                if let Ok(metadata) = std::fs::metadata(&path) {
                    if metadata.len() > config.max_file_size_bytes {
                        tracing::info!(
                            "Skipping {:?}: file size {} exceeds limit of {}",
                            path,
                            metadata.len(),
                            config.max_file_size_bytes
                        );
                        continue;
                    }
                }
                // a file is a source exactly when the registry
                // assigns it a parser (extension in any case, names such as
                // `Dockerfile`, `.h`/`.v` by content) or a
                // `.gitattributes` `linguist-language` assigns a supported one
                //. The language attributes the file, and any error, for telemetry.
                if let Some(parser) = self.parsers.parser_for_file(&path) {
                    let language = parser.language().to_string();
                    files.push((path, language));
                } else if self.parsers.has_linguist_parser(&path) {
                    files.push((path, "unknown".to_string()));
                }
            }
        }
    }

    /// Recursively walk a directory and index supported files.
    ///
    /// Returns `(total_encountered, files_parsed, files_skipped)`.
    pub async fn index_directory(
        &self,
        graph: &Arc<RwLock<CodeGraph>>,
        dir: &Path,
        config: &IndexConfig,
        counter: Arc<std::sync::atomic::AtomicUsize>,
    ) -> DirectoryResult {
        self.index_files(graph, self.source_files(dir, config), config, &counter).await
    }

    async fn index_files(
        &self,
        graph: &Arc<RwLock<CodeGraph>>,
        files: Vec<(PathBuf, String)>,
        config: &IndexConfig,
        counter: &std::sync::atomic::AtomicUsize,
    ) -> DirectoryResult {
        use std::sync::atomic::Ordering;
        let (mut total, mut parsed, mut skipped) = (0usize, 0usize, 0usize);
        let mut by_language: std::collections::HashMap<String, usize> = Default::default();
        let mut parser_errors: std::collections::HashMap<String, usize> = Default::default();
        for (path, language) in files {
            if crate::index_operation::quiesce_pending() {
                break;
            }
            if counter.load(Ordering::Relaxed) >= config.max_files {
                tracing::warn!("Reached max indexed file limit of {}; stopping", config.max_files);
                break;
            }
            if !path.is_file() {
                continue; // gone since the walk: a deletion, not an error
            }
            match self.index_file(graph, &path).await {
                Ok(was_parsed) => {
                    total += 1;
                    counter.fetch_add(1, Ordering::Relaxed);
                    *by_language.entry(language).or_insert(0) += 1;
                    crate::index_observation::advance(usize::from(was_parsed), usize::from(!was_parsed), 0);
                    if was_parsed {
                        parsed += 1;
                    } else {
                        skipped += 1;
                        tracing::trace!("Skipped unchanged: {:?}", path);
                    }
                }
                Err(e) => {
                    tracing::warn!("Failed to index {:?}: {}", path, e);
                    crate::index_observation::advance(0, 0, 1);
                    *parser_errors.entry(language).or_insert(0) += 1;
                }
            }
        }
        (total, parsed, skipped, by_language, parser_errors)
    }

    /// Index a single file. Returns `Ok(true)` if the file was parsed,
    /// `Ok(false)` if it was skipped because the content hash is unchanged.
    pub async fn index_file(
        &self,
        graph: &Arc<RwLock<CodeGraph>>,
        path: &Path,
    ) -> Result<bool, String> {
        // Read content and compute hash
        let content = std::fs::read(path).map_err(|e| format!("Read error: {e}"))?;
        let hash = Self::hash_content(&content);

        // Check if file content has changed since last index
        {
            let state = self.index_state.lock().await;
            if let Some(cached_hash) = state.get_hash(path) {
                if cached_hash == hash {
                    return Ok(false); // Unchanged
                }
            }
        }

        // File is new or changed — remove old nodes and parse
        {
            let mut g = graph.write().await;
            for old_id in crate::watcher::FileWatcher::owned_node_ids(&g, path) {
                let _ = g.delete_node(old_id);
            }

            match self.parsers.parse_file(path, &mut g) {
                Ok(_file_info) => {
                    drop(g);
                    // Update hash in index state
                    let mut state = self.index_state.lock().await;
                    state.set_hash(path.to_path_buf(), hash);
                    Ok(true)
                }
                Err(e) => Err(format!("{:?}", e)),
            }
        }
    }
}

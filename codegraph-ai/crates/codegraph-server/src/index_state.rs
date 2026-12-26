// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Extends persisted index state with a schema version, git
//   snapshots, publish manifest checks, checked saves and index provenance reporting.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Persistent index state — shared by both LSP and MCP backends.
//!
//! Saves file content hashes to disk so incremental indexing survives
//! server restarts. Only changed files are re-parsed on next startup.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const PUBLISH_MANIFEST: &str = ".codegraph-publish.json";
const MAX_PUBLISH_MANIFEST_BYTES: u64 = 4096;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WorkspaceIndexRecord {
    path: String,
    revision_before: Option<String>,
    revision: Option<String>,
    dirty_at_index: Option<bool>,
    source_stable: Option<bool>,
    indexed_at_unix: u64,
    indexed_file_count: usize,
    #[serde(default)]
    manager_manifest_present: bool,
    #[serde(default)]
    manager_manifest: Option<PublishManifest>,
    #[serde(default)]
    manager_tree_digest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct PublishManifest {
    repository_id: String,
    job_id: String,
    generation: u64,
    commit_sha: Option<String>,
    tree_digest: String,
}

#[derive(Debug, Clone)]
pub struct WorkspaceGitSnapshot {
    path: PathBuf,
    revision: Option<String>,
    dirty: Option<bool>,
    manager_manifest_present: bool,
    manager_manifest: Option<PublishManifest>,
    manager_tree_digest: Option<String>,
}

/// version of the persisted index state. 3: Rust enum variants are `EnumVariant` nodes; a
/// state written before it drops the hashes of the `.rs` files, so the next index parses them again.
pub(crate) const INDEX_STATE_SCHEMA_VERSION: u32 = 3;

#[derive(Debug, Serialize, Deserialize, Default)]
struct PersistedIndexState {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    hashes: HashMap<String, u64>,
    #[serde(default)]
    generation: u64,
    #[serde(default)]
    workspaces: Vec<WorkspaceIndexRecord>,
}

/// Persistent index state for a project.
pub struct IndexState {
    /// Project slug (determines storage path)
    slug: String,
    /// File content hashes: path → FNV-1a hash
    hashes: HashMap<PathBuf, u64>,
    /// Some when the workspace is ephemeral (test harness tempdir).
    /// Routes the state file to `<root>/.codegraph-state/index_state.json`
    /// instead of `~/.codegraph/projects/<slug>/` so we don't pollute
    /// the global registry.
    ephemeral_root: Option<PathBuf>,
    generation: u64,
    workspaces: Vec<WorkspaceIndexRecord>,
}

impl IndexState {
    /// Create a new empty index state for a project.
    pub fn new(slug: &str) -> Self {
        Self {
            slug: slug.to_string(),
            hashes: HashMap::new(),
            ephemeral_root: None,
            generation: 0,
            workspaces: Vec::new(),
        }
    }

    /// Create state for a workspace, detecting whether the path is
    /// an ephemeral test-harness tempdir and routing state-file
    /// storage appropriately.
    pub fn for_workspace(slug: &str, workspace_path: &Path) -> Self {
        let ephemeral_root = if crate::memory::is_ephemeral_workspace(workspace_path) {
            Some(workspace_path.to_path_buf())
        } else {
            None
        };
        Self {
            slug: slug.to_string(),
            hashes: HashMap::new(),
            ephemeral_root,
            generation: 0,
            workspaces: Vec::new(),
        }
    }

    /// Path to the state file:
    /// - global:    `~/.codegraph/projects/<slug>/index_state.json`
    /// - ephemeral: `<workspace>/.codegraph-state/index_state.json`
    fn state_path(&self) -> PathBuf {
        if std::env::var_os("CODEGRAPH_STORAGE_ROOT").is_some() {
            if let Ok(root) = crate::memory::codegraph_home_dir() {
                return root
                    .join("projects")
                    .join(&self.slug)
                    .join("index_state.json");
            }
        }
        if let Some(root) = &self.ephemeral_root {
            return root.join(".codegraph-state").join("index_state.json");
        }
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(home)
            .join(".codegraph")
            .join("projects")
            .join(&self.slug)
            .join("index_state.json")
    }

    /// Check if a saved state exists on disk.
    pub fn exists_on_disk(&self) -> bool {
        self.state_path().exists()
    }

    /// Load saved hashes from disk. Returns number of entries loaded.
    pub fn load(&mut self) -> usize {
        let path = self.state_path();
        let json = match std::fs::read_to_string(&path) {
            Ok(j) => j,
            Err(_) => return 0,
        };

        let value: serde_json::Value = match serde_json::from_str(&json) {
            Ok(value) => value,
            Err(e) => {
                tracing::warn!("Failed to parse index state: {}", e);
                return 0;
            }
        };

        let saved = if value.get("hashes").is_some() {
            match serde_json::from_value::<PersistedIndexState>(value) {
                Ok(saved) => saved,
                Err(e) => {
                    tracing::warn!("Failed to parse index state metadata: {}", e);
                    return 0;
                }
            }
        } else {
            match serde_json::from_value::<HashMap<String, u64>>(value) {
                Ok(hashes) => PersistedIndexState {
                    hashes,
                    ..Default::default()
                },
                Err(e) => {
                    tracing::warn!("Failed to parse legacy index state: {}", e);
                    return 0;
                }
            }
        };

        self.hashes.clear();
        // a state older than version 3 was written by a graph without `EnumVariant` nodes
        let reparse_rust = saved.schema_version < 3;
        let mut dropped = 0usize;
        for (path_str, hash) in &saved.hashes {
            if reparse_rust && path_str.ends_with(".rs") {
                dropped += 1;
                continue;
            }
            self.hashes.insert(PathBuf::from(path_str), *hash);
        }
        if dropped > 0 {
            tracing::info!("Index state version {} < 3: {} Rust files will be parsed again", saved.schema_version, dropped);
        }
        self.generation = saved.generation;
        self.workspaces = saved.workspaces;

        tracing::info!(
            "Loaded index state ({} files) from {:?}",
            self.hashes.len(),
            path
        );
        self.hashes.len()
    }

    /// Save current hashes to disk.
    pub fn save(&self) {
        if let Err(error) = self.save_checked() {
            tracing::warn!("Failed to save index state: {}", error);
        }
    }

    pub fn save_checked(&self) -> std::io::Result<()> {
        if self.hashes.is_empty() && self.generation == 0 {
            return Ok(());
        }

        let hashes: HashMap<String, u64> = self
            .hashes
            .iter()
            .map(|(path, hash)| (path.display().to_string(), *hash))
            .collect();
        let state = PersistedIndexState {
            schema_version: INDEX_STATE_SCHEMA_VERSION,
            hashes,
            generation: self.generation,
            workspaces: self.workspaces.clone(),
        };

        let path = self.state_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_vec(&state).map_err(std::io::Error::other)?;
        let temporary = path.with_extension("json.tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(0x20000);
        }
        let mut file = options.open(&temporary)?;
        std::io::Write::write_all(&mut file, &json)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, &path)?;
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
        tracing::info!("Saved index state ({} files)", state.hashes.len());
        Ok(())
    }

    /// Get the hash for a file path.
    pub fn get_hash(&self, path: &Path) -> Option<u64> {
        self.hashes.get(path).copied()
    }

    /// Set the hash for a file path.
    pub fn set_hash(&mut self, path: PathBuf, hash: u64) {
        self.hashes.insert(path, hash);
    }

    /// Remove a file from the state.
    pub fn remove(&mut self, path: &Path) {
        self.hashes.remove(path);
    }

    /// Clear all hashes.
    pub fn clear(&mut self) {
        self.hashes.clear();
    }

    /// Get all hashes (for comparison).
    pub fn all_hashes(&self) -> &HashMap<PathBuf, u64> {
        &self.hashes
    }

    /// Number of tracked files.
    pub fn len(&self) -> usize {
        self.hashes.len()
    }

    /// Is the state empty?
    pub fn is_empty(&self) -> bool {
        self.hashes.is_empty()
    }

    /// Merge from an existing HashMap (used by MCP backend's file_hashes).
    pub fn merge_from(&mut self, other: &HashMap<PathBuf, u64>) {
        for (path, hash) in other {
            self.hashes.insert(path.clone(), *hash);
        }
    }

    pub fn capture_workspaces(folders: &[PathBuf]) -> Vec<WorkspaceGitSnapshot> {
        folders
            .iter()
            .flat_map(|root| {
                discover_workspace_paths(root)
                    .into_iter()
                    .map(|path| capture_workspace(&path))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    pub fn mark_indexed(&mut self, before: Vec<WorkspaceGitSnapshot>) {
        let after = Self::capture_workspaces(
            &before
                .iter()
                .map(|snapshot| snapshot.path.clone())
                .collect::<Vec<_>>(),
        );
        let indexed_at_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        let indexed_paths: Vec<PathBuf> = self.hashes.keys().cloned().collect();
        self.generation = self.generation.saturating_add(1);
        self.workspaces = before
            .into_iter()
            .zip(after)
            .map(|(before, after)| {
                let manager_manifest_present =
                    before.manager_manifest_present || after.manager_manifest_present;
                let source_stable = if manager_manifest_present {
                    match (&before.manager_manifest, &after.manager_manifest) {
                        (Some(before_manifest), Some(after_manifest)) => Some(
                            before_manifest == after_manifest
                                && before.manager_tree_digest.as_deref()
                                    == Some(before_manifest.tree_digest.as_str())
                                && after.manager_tree_digest.as_deref()
                                    == Some(after_manifest.tree_digest.as_str()),
                        ),
                        _ => None,
                    }
                } else {
                    let stable = before.revision.is_some()
                        && before.revision == after.revision
                        && before.dirty == Some(false)
                        && after.dirty == Some(false);
                    if before.dirty.is_none() || after.dirty.is_none() || before.revision.is_none()
                    {
                        None
                    } else {
                        Some(stable)
                    }
                };
                let indexed_file_count = indexed_paths
                    .iter()
                    .filter(|path| path.starts_with(&before.path))
                    .count();
                WorkspaceIndexRecord {
                    path: before.path.display().to_string(),
                    revision_before: before.revision.clone(),
                    revision: after.revision.or(before.revision),
                    dirty_at_index: before.dirty,
                    source_stable,
                    indexed_at_unix,
                    indexed_file_count,
                    manager_manifest_present,
                    manager_manifest: before.manager_manifest,
                    manager_tree_digest: before.manager_tree_digest,
                }
            })
            .collect();
    }

    pub fn published_snapshots(
        workspace_folders: &[PathBuf],
    ) -> Result<Vec<crate::index_operation::OperationSnapshot>, &'static str> {
        let mut snapshots = Vec::new();
        for workspace in Self::capture_workspaces(workspace_folders) {
            if !workspace.manager_manifest_present {
                continue;
            }
            let manifest = workspace
                .manager_manifest
                .ok_or("INDEX_SNAPSHOT_MISMATCH")?;
            if workspace.manager_tree_digest.as_deref() != Some(manifest.tree_digest.as_str()) {
                return Err("INDEX_SNAPSHOT_MISMATCH");
            }
            let snapshot = crate::index_operation::OperationSnapshot {
                repository_id: manifest.repository_id,
                job_id: manifest.job_id,
                publish_generation: manifest.generation,
                commit_sha: manifest.commit_sha,
                tree_digest: manifest.tree_digest,
            };
            if !snapshot.valid() {
                return Err("INDEX_SNAPSHOT_MISMATCH");
            }
            snapshots.push(snapshot);
        }
        snapshots.sort_by(|left, right| left.repository_id.cmp(&right.repository_id));
        Ok(snapshots)
    }

    pub fn operation_snapshots(
        &self,
        workspace_folders: &[PathBuf],
    ) -> Result<(u64, Vec<crate::index_operation::OperationSnapshot>), &'static str> {
        let current: Vec<_> = workspace_folders
            .iter()
            .flat_map(|root| Self::capture_workspaces(std::slice::from_ref(root)))
            .collect();
        let mut snapshots = Vec::new();
        for workspace in current
            .iter()
            .filter(|workspace| workspace.manager_manifest_present)
        {
            let manifest = workspace
                .manager_manifest
                .as_ref()
                .ok_or("INDEX_SNAPSHOT_MISMATCH")?;
            let record = self
                .workspaces
                .iter()
                .find(|record| Path::new(&record.path) == workspace.path)
                .ok_or("INDEX_SNAPSHOT_MISMATCH")?;
            if record.manager_manifest.as_ref() != Some(manifest)
                || workspace.manager_tree_digest.as_deref() != Some(manifest.tree_digest.as_str())
                || record.manager_tree_digest.as_deref() != Some(manifest.tree_digest.as_str())
                || record.source_stable == Some(false)
            {
                return Err("INDEX_SNAPSHOT_MISMATCH");
            }
            let snapshot = crate::index_operation::OperationSnapshot {
                repository_id: manifest.repository_id.clone(),
                job_id: manifest.job_id.clone(),
                publish_generation: manifest.generation,
                commit_sha: manifest.commit_sha.clone(),
                tree_digest: manifest.tree_digest.clone(),
            };
            if !snapshot.valid() {
                return Err("INDEX_SNAPSHOT_MISMATCH");
            }
            snapshots.push(snapshot);
        }
        snapshots.sort_by(|left, right| left.repository_id.cmp(&right.repository_id));
        Ok((self.generation, snapshots))
    }

    pub fn provenance(&self, workspace_folders: &[PathBuf]) -> serde_json::Value {
        let mut has_unknown = self.generation == 0 || workspace_folders.is_empty();
        let mut has_stale = false;
        let mut diagnostics = Vec::new();
        if self.generation == 0 || workspace_folders.is_empty() {
            diagnostics.push("No completed index generation is available".to_string());
        }
        let mut workspace_reports = Vec::new();
        for path in workspace_folders {
            let mut current = Self::capture_workspaces(std::slice::from_ref(path));
            let known_directories: Vec<PathBuf> = self
                .workspaces
                .iter()
                .filter(|record| {
                    record.manager_manifest_present
                        && Path::new(&record.path).starts_with(path)
                        && Path::new(&record.path) != path
                        && Path::new(&record.path).is_dir()
                        && !Path::new(&record.path).is_symlink()
                })
                .map(|record| PathBuf::from(&record.path))
                .filter(|known| !current.iter().any(|snapshot| snapshot.path == *known))
                .collect();
            if !known_directories.is_empty() {
                current.retain(|snapshot| snapshot.path != *path);
            }
            current.extend(
                known_directories
                    .iter()
                    .map(|known| capture_workspace(known)),
            );
            let current_paths: HashSet<String> = current
                .iter()
                .map(|snapshot| snapshot.path.display().to_string())
                .collect();
            let legacy_aggregate = current.iter().any(|snapshot| snapshot.path != *path)
                && self.workspaces.iter().any(|record| {
                    Path::new(&record.path) == path && !record.manager_manifest_present
                });

            for snapshot in &current {
                let snapshot_path = snapshot.path.display().to_string();
                let record = self
                    .workspaces
                    .iter()
                    .find(|record| record.path == snapshot_path);
                let (workspace_freshness, diagnostic) = match record {
                    Some(record) if snapshot.manager_manifest_present => {
                        Self::manager_workspace_freshness(record, snapshot)
                    }
                    Some(record) => Self::git_workspace_freshness(record, snapshot),
                    None if legacy_aggregate => (
                        "unknown",
                        Some(format!(
                            "Per-workspace provenance is unavailable for {snapshot_path}"
                        )),
                    ),
                    None => (
                        "stale",
                        Some(format!(
                            "Workspace {snapshot_path} is not present in generation {}",
                            self.generation
                        )),
                    ),
                };
                if workspace_freshness == "stale" {
                    has_stale = true;
                } else if workspace_freshness == "unknown" {
                    has_unknown = true;
                }
                if let Some(diagnostic) = diagnostic {
                    diagnostics.push(diagnostic);
                }
                workspace_reports.push(Self::workspace_report(
                    record,
                    snapshot,
                    workspace_freshness,
                ));
            }

            for record in self.workspaces.iter().filter(|record| {
                record.manager_manifest_present
                    && Path::new(&record.path).starts_with(path)
                    && Path::new(&record.path) != path
            }) {
                if !current_paths.contains(&record.path) {
                    has_stale = true;
                    diagnostics.push(format!("Published workspace {} is missing", record.path));
                    workspace_reports.push(serde_json::json!({
                        "path": record.path,
                        "revision": record.revision,
                        "revision_before": record.revision_before,
                        "dirty_at_index": record.dirty_at_index,
                        "source_stable": record.source_stable,
                        "indexed_at_unix": record.indexed_at_unix,
                        "indexed_file_count": record.indexed_file_count,
                        "repository_id": record.manager_manifest.as_ref().map(|manifest| &manifest.repository_id),
                        "job_id": record.manager_manifest.as_ref().map(|manifest| &manifest.job_id),
                        "publish_generation": record.manager_manifest.as_ref().map(|manifest| manifest.generation),
                        "tree_digest": record.manager_tree_digest,
                        "freshness": "stale",
                    }));
                }
            }
        }
        let freshness = if has_stale {
            "stale"
        } else if has_unknown {
            "unknown"
        } else {
            "aligned"
        };
        serde_json::json!({
            "freshness": freshness,
            "diagnostics": diagnostics,
            "generation": self.generation,
            "workspaces": workspace_reports,
            "engine": {
                "version": crate::metadata::VERSION,
                "revision": crate::metadata::GIT_HASH,
                "sourceRevision": crate::metadata::SOURCE_REVISION,
                "buildTimestamp": crate::metadata::BUILD_TIMESTAMP,
            },
        })
    }

    fn git_workspace_freshness(
        record: &WorkspaceIndexRecord,
        current: &WorkspaceGitSnapshot,
    ) -> (&'static str, Option<String>) {
        if record.dirty_at_index == Some(true) {
            return (
                "unknown",
                Some(format!(
                    "Workspace {} was dirty when indexing started",
                    record.path
                )),
            );
        }
        if record.source_stable == Some(false) {
            return (
                "stale",
                Some(format!("Workspace {} changed during indexing", record.path)),
            );
        }
        match (
            &record.revision,
            &current.revision,
            current.dirty,
            record.source_stable,
        ) {
            (Some(indexed), Some(now), Some(false), Some(true)) if indexed == now => {
                ("aligned", None)
            }
            (Some(_), Some(_), Some(true), _) => (
                "stale",
                Some(format!("Workspace {} has uncommitted changes", record.path)),
            ),
            (Some(indexed), Some(now), Some(false), _) if indexed != now => (
                "stale",
                Some(format!(
                    "Workspace {} is now at revision {now}",
                    record.path
                )),
            ),
            _ => (
                "unknown",
                Some(format!("Git provenance is unavailable for {}", record.path)),
            ),
        }
    }

    fn manager_workspace_freshness(
        record: &WorkspaceIndexRecord,
        current: &WorkspaceGitSnapshot,
    ) -> (&'static str, Option<String>) {
        let Some(current_manifest) = current.manager_manifest.as_ref() else {
            return (
                "unknown",
                Some(format!(
                    "Publish manifest is invalid or unreadable for {}",
                    record.path
                )),
            );
        };
        if current.manager_tree_digest.as_deref() != Some(current_manifest.tree_digest.as_str()) {
            return (
                "stale",
                Some(format!(
                    "Published workspace {} differs from its tree digest",
                    record.path
                )),
            );
        }
        if !record.manager_manifest_present {
            return (
                "unknown",
                Some(format!(
                    "Index provenance for {} predates manifest tracking",
                    record.path
                )),
            );
        }
        let Some(indexed_manifest) = record.manager_manifest.as_ref() else {
            return (
                "unknown",
                Some(format!(
                    "Indexed publish manifest is unavailable for {}",
                    record.path
                )),
            );
        };
        if record.source_stable == Some(false) {
            return (
                "stale",
                Some(format!(
                    "Published workspace {} changed during indexing",
                    record.path
                )),
            );
        }
        if indexed_manifest != current_manifest
            || record.manager_tree_digest.as_deref() != Some(indexed_manifest.tree_digest.as_str())
        {
            return (
                "stale",
                Some(format!(
                    "Published workspace {} changed since indexing",
                    record.path
                )),
            );
        }
        if record.source_stable != Some(true) || current_manifest.commit_sha.is_none() {
            return (
                "unknown",
                Some(format!(
                    "Source provenance is incomplete for {}",
                    record.path
                )),
            );
        }
        ("aligned", None)
    }

    fn workspace_report(
        record: Option<&WorkspaceIndexRecord>,
        current: &WorkspaceGitSnapshot,
        freshness: &str,
    ) -> serde_json::Value {
        let manifest = current.manager_manifest.as_ref();
        serde_json::json!({
            "path": current.path,
            "revision": manifest.and_then(|manifest| manifest.commit_sha.as_ref()).or(current.revision.as_ref()),
            "revision_before": record.and_then(|record| record.revision_before.as_ref()),
            "dirty_at_index": record.and_then(|record| record.dirty_at_index),
            "source_stable": record.and_then(|record| record.source_stable),
            "indexed_at_unix": record.map(|record| record.indexed_at_unix),
            "indexed_file_count": record.map(|record| record.indexed_file_count).unwrap_or(0),
            "repository_id": manifest.map(|manifest| &manifest.repository_id),
            "job_id": manifest.map(|manifest| &manifest.job_id),
            "publish_generation": manifest.map(|manifest| manifest.generation),
            "tree_digest": manifest.map(|manifest| &manifest.tree_digest),
            "freshness": freshness,
        })
    }
}

fn git_output(path: &Path, args: &[&str]) -> Option<String> {
    Command::new("git")
        .args(args)
        .current_dir(path)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|value| !value.is_empty())
}

fn discover_workspace_paths(root: &Path) -> Vec<PathBuf> {
    if fs::symlink_metadata(root.join(PUBLISH_MANIFEST)).is_ok() {
        return vec![root.to_path_buf()];
    }

    let mut published = fs::read_dir(root)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && !path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .starts_with('.')
                && fs::symlink_metadata(path.join(PUBLISH_MANIFEST)).is_ok()
        })
        .collect::<Vec<_>>();
    published.sort();
    if published.is_empty() {
        vec![root.to_path_buf()]
    } else {
        published
    }
}

fn capture_workspace(path: &Path) -> WorkspaceGitSnapshot {
    let manifest_path = path.join(PUBLISH_MANIFEST);
    let manager_manifest_present = fs::symlink_metadata(&manifest_path).is_ok();
    if manager_manifest_present {
        let manager_manifest = read_publish_manifest(path);
        let manager_tree_digest = manager_manifest
            .as_ref()
            .and_then(|_| manager_tree_digest(path));
        let dirty = manager_manifest
            .as_ref()
            .map(|manifest| manager_tree_digest.as_deref() != Some(manifest.tree_digest.as_str()));
        return WorkspaceGitSnapshot {
            path: path.to_path_buf(),
            revision: manager_manifest
                .as_ref()
                .and_then(|manifest| manifest.commit_sha.clone()),
            dirty,
            manager_manifest_present,
            manager_manifest,
            manager_tree_digest,
        };
    }

    let revision = git_output(path, &["rev-parse", "HEAD"]);
    let dirty = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(path)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| !output.stdout.is_empty());
    WorkspaceGitSnapshot {
        path: path.to_path_buf(),
        revision,
        dirty,
        manager_manifest_present: false,
        manager_manifest: None,
        manager_tree_digest: None,
    }
}

fn read_publish_manifest(path: &Path) -> Option<PublishManifest> {
    let manifest_path = path.join(PUBLISH_MANIFEST);
    let metadata = fs::symlink_metadata(&manifest_path).ok()?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() > MAX_PUBLISH_MANIFEST_BYTES
    {
        return None;
    }
    let manifest: PublishManifest = serde_json::from_slice(&fs::read(manifest_path).ok()?).ok()?;
    if !valid_manager_id(&manifest.repository_id)
        || !valid_manager_id(&manifest.job_id)
        || manifest.generation == 0
        || !valid_sha256(&manifest.tree_digest)
        || manifest
            .commit_sha
            .as_deref()
            .is_some_and(|sha| !valid_git_sha(sha))
    {
        return None;
    }
    Some(manifest)
}

fn valid_manager_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn valid_git_sha(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

// Preserve source links, never traverse link parents.
fn source_file_link(path: &Path, root: &Path) -> Option<Vec<u8>> {
    let text = fs::read_link(path).ok()?;
    if text.is_absolute() || matches!(text.to_str()?.rsplit('/').next()?, "" | "." | "..") {
        return None;
    }
    let bytes = text.to_str()?.as_bytes().to_vec();
    if bytes.is_empty() {
        return None;
    }
    let mut parts = path
        .parent()?
        .strip_prefix(root)
        .ok()?
        .components()
        .map(|c| c.as_os_str().to_owned())
        .collect::<Vec<_>>();
    let mut saw_name = false;
    for component in text.components() {
        match component {
            std::path::Component::Normal(name) => {
                saw_name = true;
                parts.push(name.to_owned());
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if saw_name {
                    return None;
                }
                parts.pop()?;
            }
            _ => return None,
        }
    }
    if parts.is_empty()
        || parts.iter().any(|p| p == ".git")
        || (parts.len() == 1 && parts[0] == PUBLISH_MANIFEST)
    {
        return None;
    }
    let mut target = root.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        target.push(part);
        let metadata = fs::symlink_metadata(&target).ok()?;
        if index + 1 < parts.len() {
            if !metadata.is_dir() {
                return None;
            }
        } else {
            if !metadata.is_file() {
                return None;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if metadata.nlink() != 1 {
                    return None;
                }
            }
            #[cfg(not(unix))]
            {
                return None;
            }
        }
    }
    Some(bytes)
}

fn manager_tree_digest(root: &Path) -> Option<String> {
    fn collect(
        root: &Path,
        current: &Path,
        entries: &mut Vec<(Vec<String>, String, PathBuf, u8)>,
    ) -> Option<()> {
        for entry in fs::read_dir(current).ok()? {
            let path = entry.ok()?.path();
            if path == root.join(PUBLISH_MANIFEST) {
                continue;
            }
            let metadata = fs::symlink_metadata(&path).ok()?;
            let file_type = metadata.file_type();
            if file_type.is_symlink() {
                source_file_link(&path, root)?;
            }
            let relative_path = path.strip_prefix(root).ok()?;
            let relative = relative_path.to_str()?.replace('\\', "/");
            let components = relative_path
                .components()
                .map(|component| component.as_os_str().to_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()?;
            if file_type.is_symlink() {
                entries.push((components, relative, path, b'L'));
            } else if file_type.is_dir() {
                entries.push((components, relative, path.clone(), b'D'));
                collect(root, &path, entries)?;
            } else if file_type.is_file() {
                entries.push((components, relative, path, b'F'));
            } else {
                return None;
            }
        }
        Some(())
    }

    let metadata = fs::symlink_metadata(root).ok()?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return None;
    }
    let mut entries = Vec::new();
    collect(root, root, &mut entries)?;
    entries.sort_by(|left, right| left.0.cmp(&right.0));

    let mut tree = Sha256::new();
    for (_, relative, path, kind) in entries {
        tree.update(relative.as_bytes());
        tree.update([0]);
        if kind == b'D' {
            tree.update(b"D\0");
            continue;
        }
        if kind == b'L' {
            tree.update(b"L\0");
            tree.update(Sha256::digest(source_file_link(&path, root)?));
            continue;
        }
        tree.update(b"F\0");
        let mut file = fs::File::open(path).ok()?;
        let mut content = Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let count = file.read(&mut buffer).ok()?;
            if count == 0 {
                break;
            }
            content.update(&buffer[..count]);
        }
        tree.update(content.finalize());
    }
    Some(format!("{:x}", tree.finalize()))
}

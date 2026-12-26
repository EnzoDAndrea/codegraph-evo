// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds reading source excerpts from a hash-verified snapshot with
//   a manifest, and disables live reads when a query reader is set.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Source code access — unified get_symbol_source.

use codegraph::{CodeGraph, NodeId};

use crate::domain::node_props;

/// Read source code for a graph node from disk.
///
/// Reads the file path and line range from node properties, then extracts
/// the corresponding lines from the file. Checks for an inline `source`
/// property first before attempting disk I/O.
pub(crate) fn get_symbol_source(graph: &CodeGraph, node_id: NodeId) -> Option<String> {
    let node = graph.get_node(node_id).ok()?;

    // Check for inline source first
    if let Some(source) = node.properties.get_string("source") {
        return Some(source.to_string());
    }

    // Reader only serves generation-bound excerpts; live bytes may belong to B.
    if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") { return None; }

    let path = node.properties.get_string("path")?;
    let start_line = node_props::line_start_opt(node)? as usize;
    let end_line = node_props::line_end_opt(node)? as usize;

    let content = std::fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = content.lines().collect();
    if start_line > 0 && end_line <= lines.len() {
        Some(lines[start_line - 1..end_line].join("\n"))
    } else {
        None
    }
}

// A reader process belongs to one immutable generation.
// A different root cannot reuse the previous generation's digest table.
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use sha2::{Digest, Sha256};

struct Snapshot {
    root: PathBuf,
    workspace: PathBuf,
    manifest: std::collections::HashMap<String, String>,
}

impl Snapshot {
    fn open(root: PathBuf, workspace: PathBuf) -> Option<Self> {
        if !root.is_absolute() || !workspace.is_absolute() { return None; }
        let bytes = std::fs::read(root.parent()?.join("sources-manifest.json")).ok()?;
        let manifest = serde_json::from_slice(&bytes).ok()?;
        Some(Self { root, workspace, manifest })
    }

    fn excerpt(&self, path: &Path, first: usize, last: usize) -> Option<String> {
        if first == 0 || last < first { return None; }
        let relative = path.strip_prefix(&self.workspace).ok()?;
        let key = relative.to_str()?;
        if key.is_empty() || key.contains(['\\', '\0'])
            || !relative.components().all(|c| matches!(c, Component::Normal(_))) {
            return None;
        }
        let expected = self.manifest.get(key)?;
        let base = self.root.canonicalize().ok()?;
        let file = base.join(relative).canonicalize().ok()?;
        if !file.starts_with(&base) { return None; }
        let meta = std::fs::metadata(&file).ok()?;
        if !meta.is_file() || meta.len() > crate::indexer::MAX_SOURCE_BYTES { return None; }
        let bytes = std::fs::read(file).ok()?;
        if format!("{:x}", Sha256::digest(&bytes)) != *expected { return None; }
        let content = std::str::from_utf8(&bytes).ok()?;
        let mut lines = content.lines().skip(first - 1);
        let mut snippet = lines.next()?.to_owned();
        for _ in first..last {
            snippet.push('\n');
            snippet.push_str(lines.next()?);
        }
        Some(snippet)
    }
}

pub(crate) fn context_source(graph: &CodeGraph, id: NodeId) -> Option<String> {
    if std::env::var("CODEGRAPH_QUERY_READER").as_deref() != Ok("true") {
        return get_symbol_source(graph, id);
    }
    let node = graph.get_node(id).ok()?;
    if let Some(inline) = node.properties.get_string("source") { return Some(inline.to_owned()); }
    static SNAPSHOT: OnceLock<Option<Snapshot>> = OnceLock::new();
    let root = PathBuf::from(std::env::var_os("CODEGRAPH_SOURCE_SNAPSHOT_ROOT")?);
    let workspace = PathBuf::from(std::env::var_os("CODEGRAPH_WORKSPACE_ROOT")?);
    let snapshot = SNAPSHOT.get_or_init(|| Snapshot::open(root.clone(), workspace.clone())).as_ref()?;
    if snapshot.root != root || snapshot.workspace != workspace { return None; }
    snapshot.excerpt(Path::new(node.properties.get_string("path")?),
        node_props::line_start_opt(node)? as usize, node_props::line_end_opt(node)? as usize)
}

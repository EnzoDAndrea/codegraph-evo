// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! a `….workspace = true`
//! pair of a Cargo manifest (`cargo_workspace_ref`, set by codegraph-toml) references the inherited key of the
//! workspace root Cargo picks (`find_root`): the manifest itself when it has a `workspace` table, the directory named
//! by `package.workspace`, else the nearest indexed ancestor manifest with a `workspace` table that does not exclude
//! the member. The unique node with that qualified name in the root is the target; missing or duplicated ⇒ no edge.
//! The pass removes its own edges first, so it is idempotent and follows partial reindexing.
//!
//! the manifest must
//! also be a member of that root as Cargo proves it (`find_members`): the root itself, a `workspace.members` path or
//! glob not excluded, or a `path` dependency of the root or of a member, recursively, inside the root directory.
//!
//! a dependency inherited with `workspace = true` by a member counts with
//! the `path` of the root's `[workspace.dependencies]` entry, relative to the root directory.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

const RESOLVER: &str = "cargo_workspace_v1";

/// `a/b/../c` → `a/c` without touching the file system.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

struct Manifest {
    root: bool,
    members: Vec<String>,
    exclude: Vec<String>,
    pointer: Option<String>,
    /// `path` dependencies as written.
    paths: Vec<String>,
    /// dependencies inherited with `workspace = true`.
    inherited: Vec<String>,
    /// `[workspace.dependencies]` name → `path` (root manifests).
    workspace_paths: HashMap<String, String>,
}

/// one component against one glob component (`*`, `?`, `[…]`, `[!…]`).
fn component_matches(pattern: &[char], text: &[char]) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some('*') => (0..=text.len()).any(|skip| component_matches(&pattern[1..], &text[skip..])),
        Some('?') => !text.is_empty() && component_matches(&pattern[1..], &text[1..]),
        Some('[') => {
            let Some(close) = pattern.iter().skip(2).position(|c| *c == ']').map(|p| p + 2) else {
                return text.first() == Some(&'[') && component_matches(&pattern[1..], &text[1..]);
            };
            let Some(c) = text.first() else { return false };
            let (negated, set) = match pattern[1] {
                '!' => (true, &pattern[2..close]),
                _ => (false, &pattern[1..close]),
            };
            let mut found = false;
            let mut i = 0;
            while i < set.len() {
                if i + 2 < set.len() && set[i + 1] == '-' {
                    found |= set[i] <= *c && *c <= set[i + 2];
                    i += 3;
                } else {
                    found |= set[i] == *c;
                    i += 1;
                }
            }
            found != negated && component_matches(&pattern[close + 1..], &text[1..])
        }
        Some(p) => text.first() == Some(p) && component_matches(&pattern[1..], &text[1..]),
    }
}

/// path components against glob components (`**`: zero or more components).
fn glob_matches(pattern: &[String], path: &[String]) -> bool {
    match pattern.first() {
        None => path.is_empty(),
        Some(p) if p == "**" => (0..=path.len()).any(|skip| glob_matches(&pattern[1..], &path[skip..])),
        Some(p) => {
            !path.is_empty()
                && component_matches(&p.chars().collect::<Vec<_>>(), &path[0].chars().collect::<Vec<_>>())
                && glob_matches(&pattern[1..], &path[1..])
        }
    }
}

fn components(path: &Path) -> Vec<String> {
    path.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect()
}

/// a `workspace.members` entry naming `member_dir` (path or glob).
fn listed(root_dir: &Path, entry: &str, member_dir: &Path) -> bool {
    if !entry.contains(['*', '?', '[']) {
        return member_dir == normalize(&root_dir.join(entry));
    }
    let Ok(relative) = member_dir.strip_prefix(root_dir) else { return false };
    glob_matches(&components(&normalize(Path::new(entry))), &components(relative))
}

/// Cargo's `WorkspaceRootConfig::is_excluded`: under an `exclude` path and not under a `members` entry taken as a
/// path as written (a glob member is never an explicit member there).
fn excluded(root_dir: &Path, manifest: &Manifest, member_dir: &Path) -> bool {
    let under = |p: &String| member_dir.starts_with(normalize(&root_dir.join(p)));
    manifest.exclude.iter().any(under) && !manifest.members.iter().any(under)
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }

    let mut manifests: HashMap<PathBuf, Vec<Manifest>> = HashMap::new();
    let mut keys: HashMap<(PathBuf, String), Vec<(NodeId, String)>> = HashMap::new();
    let mut refs: Vec<(NodeId, PathBuf, String, i64)> = Vec::new();
    let json = |value: Option<&str>| -> Vec<String> { value.and_then(|v| serde_json::from_str(v).ok()).unwrap_or_default() };
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if p.get_string("language") != Some("toml") {
            continue;
        }
        let Some(path) = p.get_string("path").map(|path| normalize(Path::new(path))) else { continue };
        if path.file_name().is_none_or(|n| n != "Cargo.toml") {
            continue;
        }
        if node.node_type == NodeType::CodeFile {
            manifests.entry(path).or_default().push(Manifest {
                root: p.get_bool("cargo_workspace_root") == Some(true),
                members: json(p.get_string("cargo_workspace_members")),
                exclude: json(p.get_string("cargo_workspace_exclude")),
                pointer: p.get_string("cargo_package_workspace").map(str::to_owned),
                paths: json(p.get_string("cargo_path_dependencies")),
                inherited: json(p.get_string("cargo_inherited_dependencies")),
                workspace_paths: p
                    .get_string("cargo_workspace_dependency_paths")
                    .and_then(|v| serde_json::from_str(v).ok())
                    .unwrap_or_default(),
            });
            continue;
        }
        let Some(name) = p.get_string("name") else { continue };
        let kind = p.get_string("value_kind").unwrap_or("").to_owned();
        keys.entry((path.clone(), name.to_owned())).or_default().push((id, kind));
        if let Some(target) = p.get_string("cargo_workspace_ref") {
            refs.push((id, path, target.to_owned(), p.get_int("line_start").unwrap_or(0)));
        }
    }
    if refs.is_empty() {
        return;
    }

    let one = |path: &Path| -> Option<&Manifest> {
        match manifests.get(path).map(Vec::as_slice) {
            Some([manifest]) => Some(manifest),
            _ => None,
        }
    };
    // The root manifest of the member at `path`, as `cargo` finds it.
    let root_of = |path: &Path| -> Option<PathBuf> {
        let member = one(path)?;
        let member_dir = path.parent()?;
        if member.root {
            return Some(path.to_path_buf());
        }
        if let Some(pointer) = &member.pointer {
            return Some(normalize(&member_dir.join(pointer).join("Cargo.toml")));
        }
        for dir in member_dir.ancestors().skip(1) {
            let candidate = dir.join("Cargo.toml");
            match manifests.get(&candidate).map(Vec::as_slice) {
                None => continue,
                Some([manifest]) if manifest.root && !excluded(dir, manifest, member_dir) => return Some(candidate),
                Some([_]) => continue,
                // two manifests at one path: unknown
                Some(_) => return None,
            }
        }
        None
    };

    // the members Cargo finds for a root manifest.
    let members_of = |root: &Path| -> HashSet<PathBuf> {
        let mut out = HashSet::new();
        let (Some(manifest), Some(root_dir)) = (one(root), root.parent()) else { return out };
        let mut queue = vec![root.to_path_buf()];
        for candidate in manifests.keys() {
            let Some(dir) = candidate.parent() else { continue };
            if candidate != root
                && manifest.members.iter().any(|entry| listed(root_dir, entry, dir))
                && !excluded(root_dir, manifest, dir)
            {
                queue.push(candidate.clone());
            }
        }
        while let Some(current) = queue.pop() {
            if !out.insert(current.clone()) {
                continue;
            }
            let (Some(m), Some(dir)) = (one(&current), current.parent()) else { continue };
            // an inherited dependency takes the root's `path`, relative to the root
            let inherited = m.inherited.iter().filter_map(|name| manifest.workspace_paths.get(name)).map(|p| root_dir.join(p));
            for target_dir in m.paths.iter().map(|p| dir.join(p)).chain(inherited) {
                let target_dir = normalize(&target_dir);
                let target = target_dir.join("Cargo.toml");
                if target_dir.starts_with(root_dir) && !excluded(root_dir, manifest, &target_dir) && one(&target).is_some() {
                    queue.push(target);
                }
            }
        }
        out
    };
    let mut member_sets: HashMap<PathBuf, HashSet<PathBuf>> = HashMap::new();

    let mut edges: Vec<(NodeId, NodeId, i64)> = Vec::new();
    for (from, path, target, line) in &refs {
        let Some(root) = root_of(path) else { continue };
        if !one(&root).is_some_and(|m| m.root) {
            continue;
        }
        if !member_sets.entry(root.clone()).or_insert_with(|| members_of(&root)).contains(path) {
            continue;
        }
        match keys.get(&(root.clone(), target.clone())).map(Vec::as_slice) {
            Some([(to, _)]) => edges.push((*from, *to, *line)),
            Some(_) => {}
            // `[lints] workspace = true` with an implicit `workspace.lints`: each declared tool table
            None if target == "workspace.lints" => {
                let prefix = "workspace.lints.";
                let mut tools: Vec<(&String, &Vec<(NodeId, String)>)> = keys
                    .iter()
                    .filter(|((p, name), _)| {
                        p == &root
                            && name.strip_prefix(prefix).is_some_and(|tool| !tool.is_empty() && !tool.contains(['.', '[']))
                    })
                    .map(|((_, name), ids)| (name, ids))
                    .collect();
                tools.sort();
                for (_, ids) in tools {
                    if let [(to, kind)] = ids.as_slice() {
                        if kind == "table" {
                            edges.push((*from, *to, *line));
                        }
                    }
                }
            }
            None => {}
        }
    }
    for (from, to, line) in edges {
        let props = PropertyMap::new()
            .with("resolver_evidence_version", 1i64)
            .with("resolution_status", "resolved_static")
            .with("resolver", RESOLVER)
            .with("ref_line", line);
        let _ = graph.add_edge(from, to, EdgeType::References, props);
    }
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! / D2: Rust crate imports require a declared module chain.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

/// receiver chains (types through containers, elements, patterns, traits).
#[path = "rust_receiver.rs"]
mod receiver;

type Declared = std::collections::HashSet<(NodeId, String)>;

/// File-level module tree of the Rust files in the graph.
struct Modules {
    files: HashMap<String, NodeId>,
    declared: Declared,
    /// `#[path = "lit"] mod m;` at file level: (declaring file, m) → module file.
    path_files: HashMap<(NodeId, String), String>,
    /// manifest-declared target paths by package root (read once).
    targets: std::cell::RefCell<HashMap<String, Vec<String>>>,
    /// the crate roots of each package Cargo finds by itself (`tests/x.rs`, `src/bin/x/main.rs`, …) and
    /// the ones its manifest declares, all of them; the modules each file declares; for each package, the roots of each file
    found: HashMap<String, Vec<String>>,
    roots: std::collections::HashSet<String>,
    declares: HashMap<NodeId, Vec<String>>,
    trees: std::cell::RefCell<HashMap<String, HashMap<String, Vec<String>>>>,
}

/// a source, by its path in the package, that is the root of a crate of its own.
fn cargo_target(relative: &str) -> bool {
    if matches!(relative, "build.rs" | "src/lib.rs" | "src/main.rs") {
        return true;
    }
    let rest = ["src/bin/", "tests/", "examples/", "benches/"].iter().find_map(|d| relative.strip_prefix(d));
    rest.is_some_and(|r| !r.contains('/') || r.split_once('/').is_some_and(|(_, file)| file == "main.rs"))
}

/// Lexical normalization of a path (`a/./b/../c` → `a/c`), as a string.
fn normalize_path(path: &Path) -> String {
    let mut out = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out.to_string_lossy().to_string()
}

/// the TOML tables of a manifest as (header, `key = value` lines), comments dropped.
fn manifest_tables(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut tables: Vec<(String, Vec<(String, String)>)> = vec![(String::new(), Vec::new())];
    for line in text.lines() {
        let line = line.split(" #").next().unwrap_or("").trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            tables.push((line.to_owned(), Vec::new()));
        } else if let Some((key, value)) = line.split_once('=') {
            tables.last_mut().unwrap().1.push((key.trim().trim_matches(['"', '\'']).to_owned(), value.trim().to_owned()));
        }
    }
    tables
}

/// The string value of `key` in an inline table (`{ version = "1", path = "x" }`) or a plain string value.
fn toml_field(value: &str, key: &str) -> Option<String> {
    let inner = value.trim().strip_prefix('{')?.strip_suffix('}')?;
    inner.split(',').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches(['"', '\'']).to_owned())
    })
}

/// paths of the targets a package manifest declares explicitly.
fn manifest_target_paths(root: &str) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(Path::new(root).join("Cargo.toml")) else { return Vec::new() };
    manifest_tables(&text)
        .into_iter()
        .filter(|(header, _)| ["[lib]", "[[bin]]", "[[test]]", "[[bench]]", "[[example]]"].contains(&header.as_str()))
        .flat_map(|(_, entries)| entries.into_iter().filter(|(k, _)| k == "path").map(|(_, v)| v.trim_matches(['"', '\'']).to_owned()))
        .map(|path| normalize_path(&Path::new(root).join(path)))
        .collect()
}

impl Modules {
    fn new(graph: &CodeGraph) -> Self {
        let files = rust_files(graph);
        let path_files = path_modules(graph, &files);
        let mut declared = declared_modules(graph);
        declared.extend(path_files.keys().cloned());
        let mut declares: HashMap<NodeId, Vec<String>> = HashMap::new();
        for (file, module) in &declared {
            declares.entry(*file).or_default().push(module.clone());
        }
        let mut out = Self { files, declared, path_files, targets: Default::default(), found: HashMap::new(), roots: Default::default(), declares, trees: Default::default() };
        for (_, n) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::CodeFile && n.properties.get_string("language") == Some("rust")) {
            let (Some(path), Some(root)) = (n.properties.get_string("path"), n.properties.get_string("rust_crate_root").filter(|r| !r.is_empty())) else { continue };
            let list = out.found.entry(root.to_owned()).or_default();
            if path.strip_prefix(root).and_then(|r| r.strip_prefix('/')).is_some_and(cargo_target) {
                list.push(path.to_owned());
            }
        }
        // (`tests/common.rs` that `tests/a.rs` declares as a module is one, though Cargo compiles it alone too)
        for list in out.found.values_mut() {
            let modules: Vec<String> = list.iter().filter_map(|p| Some((Path::new(p).parent()?.to_path_buf(), out.declares.get(out.files.get(p)?)?)))
                .flat_map(|(dir, all)| all.iter().map(move |m| dir.join(format!("{m}.rs")).to_string_lossy().to_string())).collect();
            list.retain(|p| !modules.contains(p));
        }
        for root in out.found.keys().cloned().collect::<Vec<_>>() {
            for declared in out.manifest_targets(&root).into_iter().filter(|p| out.files.contains_key(p)).collect::<Vec<_>>() {
                let list = out.found.entry(root.clone()).or_default();
                if !list.contains(&declared) {
                    list.push(declared);
                }
            }
        }
        for list in out.found.values_mut() {
            list.sort();
        }
        out.roots = out.found.values().flatten().cloned().collect();
        out
    }

    /// the crate roots of the package `root` whose module tree holds `file`.
    fn trees_of(&self, root: &str, file: &str) -> Vec<String> {
        if !self.trees.borrow().contains_key(root) {
            let mut all: HashMap<String, Vec<String>> = HashMap::new();
            for entry in self.found.get(root).into_iter().flatten() {
                let mut stack = vec![entry.clone()];
                let mut seen = std::collections::HashSet::new();
                while let Some(path) = stack.pop() {
                    if !seen.insert(path.clone()) {
                        continue;
                    }
                    if let Some(id) = self.files.get(&path) {
                        stack.extend(self.declares.get(id).into_iter().flatten().filter_map(|m| self.child(&path, m)));
                    }
                    all.entry(path).or_default().push(entry.clone());
                }
            }
            self.trees.borrow_mut().insert(root.to_owned(), all);
        }
        self.trees.borrow()[root].get(file).cloned().unwrap_or_default()
    }

    fn manifest_targets(&self, root: &str) -> Vec<String> {
        self.targets.borrow_mut().entry(root.to_owned()).or_insert_with(|| manifest_target_paths(root)).clone()
    }

    /// File of `module` declared by `current_path`: `x.rs` or `x/mod.rs`, unique.
    fn child(&self, current_path: &str, module: &str) -> Option<String> {
        let current = *self.files.get(current_path)?;
        if !self.declared.contains(&(current, module.to_owned())) {
            return None;
        }
        if let Some(file) = self.path_files.get(&(current, module.to_owned())) {
            return Some(file.clone());
        }
        let current_file = Path::new(current_path);
        let stem = current_file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let mut base = current_file.parent()?.to_path_buf();
        // (a crate root keeps its modules next to it, whatever its name)
        if !["lib", "main", "mod"].contains(&stem) && !self.roots.contains(current_path) {
            base.push(stem);
        }
        let found: Vec<String> = [base.join(format!("{module}.rs")), base.join(module).join("mod.rs")]
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .filter(|p| self.files.contains_key(p))
            .collect();
        (found.len() == 1).then(|| found[0].clone())
    }

    /// the crate targets (roots as `entries_of`) whose module tree contains `file`, where a
    /// root's `mod x;` is `x.rs`/`x/mod.rs` next to the root whatever its file name (rustc: `tests/tests.rs`).
    fn targets_of(&self, root: &str, file: &str) -> Vec<String> {
        self.trees_of(root, file)
    }

    /// Crate entries (`src/lib.rs`, `src/main.rs`, tests, examples and binaries of the package, and what the manifest
    /// declares) whose declared module tree contains `file`: `crate::` paths resolve only within them.
    fn entries_of(&self, root: &str, file: &str) -> Vec<String> {
        self.trees_of(root, file)
    }

    /// Files reached from the entries through the declared chain `modules`.
    fn destinations(&self, entries: &[String], modules: &[&str]) -> Vec<String> {
        entries
            .iter()
            .filter_map(|entry| modules.iter().try_fold(entry.clone(), |path, module| self.child(&path, module)))
            .collect()
    }
}

fn rust_files(graph: &CodeGraph) -> HashMap<String, NodeId> {
    graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::CodeFile && n.properties.get_string("language") == Some("rust"))
        .filter_map(|(id, n)| n.properties.get_string("path").map(|p| (p.to_owned(), id)))
        .collect()
}

/// File-level `mod x;` declarations; `#[path]` and nested ones are excluded (their
/// file is not `x.rs` next to the declaring file).
fn declared_modules(graph: &CodeGraph) -> Declared {
    graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Imports)
        .filter_map(|(_, e)| {
            let target = graph.get_node(e.target_id).ok()?;
            (target.properties.get_bool("is_mod_declaration").unwrap_or(false)
                && !target.properties.get_bool("mod_path_attribute").unwrap_or(false)
                && !target.properties.get_bool("mod_nested").unwrap_or(false))
                .then(|| (e.source_id, target.properties.get_string("name").unwrap_or("").to_owned()))
        })
        .collect()
}

/// the indexed file of each file-level `#[path = "lit"] mod m;`, relative to the folder of the
/// declaring file.
fn path_modules(graph: &CodeGraph, files: &HashMap<String, NodeId>) -> HashMap<(NodeId, String), String> {
    let mut out = HashMap::new();
    for (_, e) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Imports) {
        let (Ok(source), Ok(target)) = (graph.get_node(e.source_id), graph.get_node(e.target_id)) else { continue };
        let value = target.properties.get_string("mod_path_value").unwrap_or("");
        if value.is_empty() || !target.properties.get_bool("is_mod_declaration").unwrap_or(false) {
            continue;
        }
        let Some(dir) = source.properties.get_string("path").and_then(|p| Path::new(p).parent().map(Path::to_path_buf)) else { continue };
        let file = normalize_path(&dir.join(value));
        if files.contains_key(&file) {
            out.insert((e.source_id, target.properties.get_string("name").unwrap_or("").to_owned()), file);
        }
    }
    out
}

/// `crate::a::b::Name` → (["a", "b"], "Name") for plain identifier segments.
fn crate_path(namespace: &str) -> Option<(Vec<&str>, &str)> {
    let path = namespace.strip_prefix("crate::")?;
    let segments: Vec<_> = path.split("::").collect();
    if segments.len() < 2 || segments.iter().any(|s| s.is_empty() || !s.chars().all(|c| c.is_alphanumeric() || c == '_')) {
        return None;
    }
    let (name, modules) = segments.split_last()?;
    Some((modules.to_vec(), name))
}

/// References for unresolved Rust type names, never by global
/// name. `crate::a::B` follows the declared module chain; an unqualified name needs
/// a `use crate::…` binding in the referrer's own lexical scope. The target is the
/// unique top-level Class/Interface with that name in the destination file.
pub(super) fn resolve_type_refs(graph: &mut CodeGraph) {
    let modules = Modules::new(graph);
    let mut types: HashMap<(String, String), Vec<NodeId>> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        if matches!(node.node_type, NodeType::Class | NodeType::Interface)
            && node.properties.get_string("language") == Some("rust")
            && node.properties.get_string("lexical_scope").is_some_and(|s| s.is_empty())
        {
            if let (Some(path), Some(name)) = (node.properties.get_string("path"), node.properties.get_string("name")) {
                types.entry((path.to_owned(), name.to_owned())).or_default().push(id);
            }
        }
    }
    let resolve = |entries: &[String], namespace: &str| -> Vec<NodeId> {
        let Some((path, name)) = crate_path(namespace) else { return Vec::new() };
        modules
            .destinations(entries, &path)
            .iter()
            .flat_map(|path| types.get(&(path.clone(), name.to_owned())).into_iter().flatten().copied())
            .collect()
    };
    let mut edges = Vec::new();
    for (referrer_id, node) in graph.iter_nodes() {
        if !matches!(node.node_type, NodeType::Function | NodeType::Class) || node.properties.get_string("language") != Some("rust") {
            continue;
        }
        let Some(unresolved) = node.properties.get_string_list_compat("unresolved_type_refs") else { continue };
        let (Some(path), Some(root)) = (node.properties.get_string("path"), node.properties.get_string("rust_crate_root")) else { continue };
        let Some(&file_id) = modules.files.get(path) else { continue };
        if root.is_empty() {
            continue;
        }
        let entries = modules.entries_of(root, path);
        let scope = node.properties.get_string("lexical_scope").unwrap_or("");
        for type_name in &unresolved {
            let candidates: Vec<NodeId> = if type_name.contains("::") {
                resolve(&entries, type_name)
            } else {
                let mut found = Vec::new();
                for (_, edge) in graph.iter_edges().filter(|(_, e)| e.source_id == file_id && e.edge_type == EdgeType::Imports) {
                    if edge.properties.get_string("use_scope") != Some(scope) {
                        continue;
                    }
                    let Some(raw) = graph.get_node(edge.target_id).ok().and_then(|m| m.properties.get_string("import_bindings")) else { continue };
                    for binding in serde_json::from_str::<Vec<Value>>(raw).unwrap_or_default() {
                        if binding["binding"].as_str() == Some(type_name.as_str()) {
                            if let Some(namespace) = binding["namespace"].as_str() {
                                found.extend(resolve(&entries, namespace));
                            }
                        }
                    }
                }
                found.sort_unstable();
                found.dedup();
                found
            };
            if candidates.len() == 1 && !edges.contains(&(referrer_id, candidates[0])) {
                edges.push((referrer_id, candidates[0]));
            }
        }
    }
    for (from, to) in edges {
        let exists = graph.get_edges_between(from, to).unwrap_or_default().iter()
            .any(|id| graph.get_edge(*id).is_ok_and(|e| e.edge_type == EdgeType::References));
        if !exists {
            let _ = graph.add_edge(from, to, EdgeType::References, PropertyMap::new()
                .with("resolved_by", "rust_declared_module_v1")
                .with("resolver_evidence_version", 1i64));
        }
    }
}

/// Rust: every attribute use
/// (`annotation_uses`; a `derive(A, B)` is one use per name) is resolved like a type reference — a path through the
/// crate's modules, a simple name through the `use` declarations of the owner's scope, or a definition of the same
/// file — to a repository trait (derive) or to a procedural macro function (`#[proc_macro_attribute]` /
/// `#[proc_macro_derive(Name)]`): `References` owner → it (`rust_attribute_v1`). Recomputed on every pass.
pub(super) fn resolve_annotations(graph: &mut CodeGraph) {
    const RESOLVER: &str = "rust_attribute_v1";
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let owners: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("rust") && n.properties.get_string("annotation_uses").is_some())
        .map(|(id, _)| id)
        .collect();
    if owners.is_empty() {
        return;
    }
    let modules = Modules::new(graph);
    // targets by (file, name): top-level traits, and procedural macro functions by the name they are used with
    let mut targets: HashMap<(String, String), Vec<NodeId>> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if p.get_string("language") != Some("rust") || !p.get_string("lexical_scope").is_none_or(|s| s.is_empty()) {
            continue;
        }
        let Some(path) = p.get_string("path") else { continue };
        let uses: Vec<Value> = serde_json::from_str(p.get_string("annotation_uses").unwrap_or("[]")).unwrap_or_default();
        let texts: Vec<&str> = uses.iter().filter_map(|u| u["annotation"].as_str()).collect();
        match node.node_type {
            NodeType::Interface => {
                if let Some(name) = p.get_string("name") {
                    targets.entry((path.to_owned(), name.to_owned())).or_default().push(id);
                }
            }
            NodeType::Function if p.get_string("parent_class").is_none() => {
                if texts.iter().any(|t| t.trim() == "proc_macro_attribute") {
                    if let Some(name) = p.get_string("name") {
                        targets.entry((path.to_owned(), name.to_owned())).or_default().push(id);
                    }
                }
                for t in texts {
                    if let Some(derived) = t.strip_prefix("proc_macro_derive(").and_then(|r| r.split(|c| c == ',' || c == ')').next()) {
                        targets.entry((path.to_owned(), derived.trim().to_owned())).or_default().push(id);
                    }
                }
            }
            _ => {}
        }
    }
    // `crate::[m::]Name` within the owner's crate, `dep::[m::]Name` within a path dependency's library
    let resolve = |root: &str, entries: &[String], namespace: &str| -> Vec<NodeId> {
        let segments: Vec<&str> = namespace.split("::").collect();
        if segments.len() < 2 || segments.iter().any(|s| s.is_empty() || !s.chars().all(|c| c.is_alphanumeric() || c == '_')) {
            return Vec::new();
        }
        let (name, modules_path) = segments.split_last().unwrap();
        let (head, chain) = modules_path.split_first().unwrap();
        let roots: Vec<String> = match *head {
            "crate" => entries.to_vec(),
            "self" | "super" => return Vec::new(),
            dependency if !root.is_empty() => dependency_dirs(root, dependency)
                .into_iter()
                .map(|dir| Path::new(&dir).join("src").join("lib.rs").to_string_lossy().to_string())
                .filter(|lib| modules.files.contains_key(lib))
                .collect(),
            _ => Vec::new(),
        };
        modules
            .destinations(&roots, chain)
            .iter()
            .flat_map(|path| targets.get(&(path.clone(), (*name).to_owned())).into_iter().flatten().copied())
            .collect()
    };
    let mut edges: std::collections::BTreeMap<(NodeId, NodeId), (String, std::collections::BTreeSet<String>)> = Default::default();
    for owner in owners {
        let Ok(node) = graph.get_node(owner) else { continue };
        let p = node.properties.clone();
        let (Some(path), Some(raw)) = (p.get_string("path"), p.get_string("annotation_uses")) else { continue };
        let root = p.get_string("rust_crate_root").unwrap_or("");
        let file_id = modules.files.get(path).copied();
        let entries = if root.is_empty() { Vec::new() } else { modules.entries_of(root, path) };
        let scope = p.get_string("lexical_scope").unwrap_or("");
        for u in serde_json::from_str::<Vec<Value>>(raw).unwrap_or_default() {
            let (Some(text), Some(element)) = (u["annotation"].as_str(), u["element"].as_str()) else { continue };
            let name: String = text[..text.find(|c| c == '(' || c == '=').unwrap_or(text.len())].chars().filter(|c| !c.is_whitespace()).collect();
            if name.is_empty() {
                continue;
            }
            let mut found: Vec<NodeId> = if name.contains("::") {
                resolve(root, &entries, &name)
            } else {
                let mut found: Vec<NodeId> = targets.get(&(path.to_owned(), name.clone())).cloned().unwrap_or_default();
                if let Some(file_id) = file_id {
                    for (_, edge) in graph.iter_edges().filter(|(_, e)| e.source_id == file_id && e.edge_type == EdgeType::Imports) {
                        if edge.properties.get_string("use_scope") != Some(scope) {
                            continue;
                        }
                        let Some(raw) = graph.get_node(edge.target_id).ok().and_then(|m| m.properties.get_string("import_bindings")) else { continue };
                        for binding in serde_json::from_str::<Vec<Value>>(raw).unwrap_or_default() {
                            if binding["binding"].as_str() == Some(name.as_str()) {
                                if let Some(namespace) = binding["namespace"].as_str() {
                                    found.extend(resolve(root, &entries, namespace));
                                }
                            }
                        }
                    }
                }
                found
            };
            found.sort_unstable();
            found.dedup();
            if let [target] = found.as_slice() {
                if *target != owner {
                    edges.entry((owner, *target)).or_insert_with(|| (name.clone(), Default::default())).1.insert(element.to_owned());
                }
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

pub(super) fn resolve_imports(graph: &mut CodeGraph) {
    let modules = Modules::new(graph);
    let mut symbols: HashMap<(String, String), Vec<NodeId>> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        // an `extern` declaration is never an import target
        if node.node_type == NodeType::Function
            && node.properties.get_bool("is_signature") != Some(true)
            && node
                .properties
                .get_string("lexical_scope")
                .is_none_or(|s| s.is_empty())
            && node
                .properties
                .get_string("owner")
                .is_none_or(|s| s.is_empty())
        {
            if let (Some(path), Some(name)) = (
                node.properties.get_string("path"),
                node.properties.get_string("name"),
            ) {
                symbols
                    .entry((path.to_owned(), name.to_owned()))
                    .or_default()
                    .push(id);
            }
        }
    }
    let imports: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Imports)
        .filter_map(|(_, e)| {
            let target = graph.get_node(e.target_id).ok()?;
            let raw = target.properties.get_string("import_bindings")?;
            Some((
                e.source_id,
                e.target_id,
                serde_json::from_str::<Vec<Value>>(raw).ok()?,
                e.properties.get_string("use_scope").map(str::to_owned),
            ))
        })
        .collect();
    for (file_id, module_id, mut bindings, use_scope) in imports {
        let Some((root, file_path)) = graph
            .get_node(file_id)
            .ok()
            .and_then(|n| {
                Some((n.properties.get_string("rust_crate_root")?.to_owned(), n.properties.get_string("path")?.to_owned()))
            })
            .filter(|(root, _)| !root.is_empty())
        else {
            continue;
        };
        // only the crate(s) whose module tree contains the file.
        let entries = modules.entries_of(&root, &file_path);
        for binding in &mut bindings {
            let Some(namespace) = binding["namespace"].as_str() else {
                continue;
            };
            let Some(path) = namespace.strip_prefix("crate::") else {
                continue;
            };
            let segments: Vec<_> = path.split("::").collect();
            if segments.len() < 2
                || segments
                    .iter()
                    .any(|s| s.is_empty() || !s.chars().all(|c| c.is_alphanumeric() || c == '_'))
            {
                continue;
            }
            let name = segments.last().unwrap();
            let destinations = modules.destinations(&entries, &segments[..segments.len() - 1]);
            let candidates: Vec<_> = destinations
                .iter()
                .flat_map(|path| {
                    symbols
                        .get(&(path.clone(), (*name).to_owned()))
                        .into_iter()
                        .flatten()
                        .map(|id| (*id, path.clone()))
                })
                .collect();
            if candidates.len() != 1 {
                continue;
            }
            let (target, path) = &candidates[0];
            let alias = binding["binding"].as_str().unwrap_or(name).to_owned();
            let exists = graph
                .get_edges_between(file_id, *target)
                .unwrap_or_default()
                .iter()
                .any(|id| {
                    graph.get_edge(*id).is_ok_and(|e| {
                        e.edge_type == EdgeType::Imports
                            && e.properties.get_string("alias") == Some(alias.as_str())
                            && e.properties.get_string("use_scope") == use_scope.as_deref()
                    })
                });
            if !exists {
                let mut props = PropertyMap::new();
                // the binding is visible only in the use's scope.
                if let Some(scope) = &use_scope {
                    props = props.with("use_scope", scope.clone());
                }
                let _ = graph.add_edge(
                    file_id,
                    *target,
                    EdgeType::Imports,
                    props
                        .with("imported_symbol", *name)
                        .with("alias", alias)
                        .with("resolved_path", path.clone())
                        .with("resolver_evidence_version", 1i64)
                        .with("resolved_by", "rust_declared_module_v1"),
                );
            }
            binding["classification"] = Value::from("internal");
            binding["resolvedPath"] = Value::from(path.clone());
            binding["resolutionStatus"] = Value::from("resolved_static");
        }
        if let Ok(node) = graph.get_node(module_id) {
            let _ = graph.update_node_properties(
                module_id,
                node.properties
                    .clone()
                    .with("import_bindings", serde_json::to_string(&bindings).unwrap()),
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Rust module paths. A call `crate::a::f()`,
// `super::f()`, `self::m::f()`, `m::f()` after `use crate::m;` (or with `m` a declared child
// module), a `use` re-export (`pub use x::f;`, a unique glob whose item is visible to the
// importing module) and a `use` binding visible from a nested fn body resolve to the free
// function the path names, by following the declared module tree of the file's crate
//. Every step requires a unique module/function; ambiguity (cfg
// alternatives, several crates, unknown visibility, a non-unique fn-body scope) stays
// unresolved. Never by global homonymy. Trait dispatch and macros stay unresolved;
// associated functions (`Type::f`) resolve only on a unique inherent fn of a unique type
// (`rust_assoc_path_v1`).
// ---------------------------------------------------------------------------------------------

/// `resolver` / `resolved_by` of the Calls and Imports edges added here.
pub(crate) const MODULE_PATH_RESOLVER: &str = "rust_module_path_v1";
/// `resolver` of the Calls edges of method calls on a receiver whose type a chain proves.
pub(crate) const RECEIVER_TYPE_RESOLVER: &str = "rust_receiver_type_v1";
/// `resolver` of the Calls edges of a construction `S(…)` / `E::V(…)` to its type.
const CONSTRUCTOR_RESOLVER: &str = "rust_constructor_v1";
/// `resolver` of the Calls edges of `T::f(…)` / `crate::m::T::f(…)` resolved on the unique
/// inherent associated fn of the struct/enum/union the type path denotes.
pub(crate) const ASSOC_PATH_RESOLVER: &str = "rust_assoc_path_v1";
/// `resolver` of the Implements edges of `impl Trait for T` resolved across files.
pub(crate) const TRAIT_IMPL_RESOLVER: &str = "rust_trait_impl_v1";
/// `resolver` of the Calls edges of sites read in item-level macro invocations.
pub(crate) const ITEM_MACRO_RESOLVER: &str = "rust_item_macro_v1";
/// `resolver` of the References edges from a file to the `macro_rules!` it invokes.
pub(crate) const MACRO_REFERENCE_RESOLVER: &str = "rust_macro_v1";
/// standard containers a receiver chain crosses (rustc auto-deref / guard deref).
const LOCK_METHODS: &[(&str, &[&str])] = &[
    ("RwLock", &["read", "write", "try_read", "try_write", "blocking_read", "blocking_write"]),
    ("Mutex", &["lock", "try_lock", "blocking_lock"]),
    ("RefCell", &["borrow", "borrow_mut", "try_borrow", "try_borrow_mut"]),
];
/// Methods of the containers themselves or of their common traits: such a call is not auto-derefed (site open).
const WRAPPER_OWN_METHODS: &[&str] = &[
    "clone", "clone_from", "as_ref", "as_mut", "borrow", "borrow_mut", "deref", "deref_mut", "into", "try_into", "to_owned",
    "to_string", "eq", "ne", "cmp", "partial_cmp", "lt", "le", "gt", "ge", "hash", "fmt", "get_mut", "make_mut", "downgrade",
    "as_ptr", "into_inner", "into_raw", "leak", "pin", "strong_count", "weak_count", "ptr_eq", "unwrap_or_clone",
    "try_unwrap", "type_id",
];
/// macros of `std`/`core` (prelude and `#[macro_use]`): a repository macro of the same name
/// is the definition only when it is textually in scope in the same file.
const STD_MACROS: &[&str] = &[
    "assert", "assert_eq", "assert_ne", "debug_assert", "debug_assert_eq", "debug_assert_ne", "dbg", "eprint", "eprintln",
    "format", "format_args", "panic", "print", "println", "todo", "unimplemented", "unreachable", "vec", "write", "writeln",
    "matches", "cfg", "env", "option_env", "include", "include_str", "include_bytes", "concat", "stringify", "line",
    "column", "file", "module_path", "compile_error", "thread_local", "macro_rules", "debug_assert_matches", "assert_matches",
];

/// a `macro_rules!` declaration node.
struct MacroDef {
    id: NodeId,
    name: String,
    path: String,
    root: String,
    scope: String,
    line: i64,
    exported: bool,
    rules: Vec<Value>,
}

fn macro_defs(graph: &CodeGraph) -> Vec<MacroDef> {
    let mut out: Vec<MacroDef> = graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::Generic && n.properties.get_string("rust_kind") == Some("macro_rules"))
        .map(|(id, n)| {
            let p = &n.properties;
            MacroDef {
                id,
                name: p.get_string("name").unwrap_or("").to_owned(),
                path: p.get_string("path").unwrap_or("").to_owned(),
                root: p.get_string("rust_crate_root").unwrap_or("").to_owned(),
                scope: p.get_string("lexical_scope").unwrap_or("").to_owned(),
                line: p.get_int("line_start").unwrap_or(0),
                exported: p.get_bool("rust_macro_export").unwrap_or(false),
                rules: p.get_string("rust_macro_rules").and_then(|r| serde_json::from_str(r).ok()).unwrap_or_default(),
            }
        })
        .collect();
    out.sort_by_key(|d| d.id);
    out
}
/// Sites this resolver removed from `unresolved_call_sites`, restored before every pass so a
/// re-resolution (target file reparsed, renamed or deleted) never loses a call.
const RESOLVED_SITES: &str = "rust_module_path_resolved_sites";
const MAX_DEPTH: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Module {
    file: String,
    /// Inline `mod` segments inside `file`.
    inline: Vec<String>,
}

impl Module {
    fn scope(&self) -> String {
        self.inline.join("::")
    }
}

struct UseBinding {
    name: String,
    namespace: String,
    glob: bool,
}

/// Lexical context of a call site: its module and the `use` scopes visible from it, nearest
/// first (fn body, enclosing fn bodies, module), each with whether it belongs to one function.
struct Ctx {
    module: Module,
    scopes: Vec<(String, bool)>,
}

fn identifier(segment: &str) -> bool {
    let mut chars = segment.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_') && chars.all(|c| c.is_alphanumeric() || c == '_')
}

fn join(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}::{name}")
    }
}

/// `true` for an edition 2015 crate, `false` for 2018+, `None` when the manifest cannot tell.
fn edition_2015(root: &str) -> Option<bool> {
    fn edition(text: &str, table: &str) -> Option<Result<String, ()>> {
        let mut inside = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                inside = line == table;
                continue;
            }
            if !inside {
                continue;
            }
            let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
            if compact.starts_with("edition.workspace=true") || compact.starts_with("edition={workspace=true") {
                return Some(Err(()));
            }
            if let Some(value) = compact.strip_prefix("edition=") {
                return Some(Ok(value.trim_matches(|c| c == '"' || c == '\'').to_owned()));
            }
        }
        None
    }
    let manifest = std::fs::read_to_string(Path::new(root).join("Cargo.toml")).ok()?;
    let value = match edition(&manifest, "[package]") {
        Some(Ok(value)) => value,
        None => return Some(true), // Cargo default
        Some(Err(())) => {
            // the package manifest may be the workspace manifest itself (ripgrep's root `Cargo.toml`)
            let workspace = Path::new(root).ancestors().take(9).find_map(|dir| {
                let text = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
                text.lines().any(|l| l.trim() == "[workspace]").then_some(text)
            })?;
            match edition(&workspace, "[workspace.package]") {
                Some(Ok(value)) => value,
                _ => return None,
            }
        }
    };
    match value.as_str() {
        "2015" => Some(true),
        "2018" | "2021" | "2024" => Some(false),
        _ => None,
    }
}

/// the namespace a path is looked up in (free functions or types).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ns {
    Value,
    Type,
    /// `type N = …;`
    Alias,
}

/// an associated function or method of a type: (node, of an `impl Trait for T`, return type).
type Method = (NodeId, bool, String);

struct PathResolver {
    modules: Modules,
    roots: HashMap<String, String>,
    inline: HashMap<String, std::collections::HashSet<String>>,
    /// Free functions by (file, lexical scope, name).
    functions: HashMap<(String, String, String), Vec<NodeId>>,
    /// Types (struct/enum/union/trait) by (file, lexical scope, name): they shadow module names.
    types: std::collections::HashSet<(String, String, String)>,
    /// the same types as nodes (Ns::Type).
    type_items: HashMap<(String, String, String), Vec<NodeId>>,
    /// the type aliases by (file, lexical scope, name)
    alias_items: HashMap<(String, String, String), Vec<NodeId>>,
    /// (package root, type name) -> number of Class/Interface nodes of that name in the package.
    type_names: HashMap<(String, String), usize>,
    /// methods and associated functions by (package root, owner, name).
    methods: HashMap<(String, String, String), Vec<Method>>,
    /// for a type name not unique in its package, the methods by the type node their `impl`
    /// denotes in its own module; (root, name) with an `impl` owner not provable are undecidable.
    methods_by_type: HashMap<(NodeId, String), Vec<Method>>,
    unattributed: std::collections::HashSet<(String, String)>,
    visibility: HashMap<NodeId, (String, String)>,
    /// Number of functions (any owner) whose body has this lexical scope.
    bodies: HashMap<(String, String), usize>,
    uses: HashMap<(String, String), Vec<UseBinding>>,
    parents: HashMap<String, Vec<String>>,
    editions: HashMap<String, Option<bool>>,
    /// extern crates by (package root, crate name): the dependency's library entry.
    crates: std::cell::RefCell<HashMap<(String, String), Vec<Module>>>,
    /// per package root, the library (crate name, entry file); per file, whether it is part of
    /// that library (its own crate name is then not an extern crate)
    own_libs: std::cell::RefCell<HashMap<String, Option<(String, String)>>>,
    in_own_lib: std::cell::RefCell<HashMap<String, bool>>,
    /// the names being looked up (globs that name each other come back to them) and what each module
    /// gave for a name looked up from outside
    looking: std::cell::RefCell<std::collections::HashSet<(Module, String, u8)>>,
    given: std::cell::RefCell<HashMap<(Module, String, u8), Vec<NodeId>>>,
    given_modules: std::cell::RefCell<HashMap<(Module, String), Vec<Module>>>,
}

/// the directories of the dependencies named `name` (as written in code: `-` read as `_`) in a
/// package manifest; an empty string for a dependency that is not a `path` (directly or through the workspace).
fn dependency_dirs(root: &str, name: &str) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(Path::new(root).join("Cargo.toml")) else { return Vec::new() };
    let is_dependency_table = |header: &str| {
        let h = header.trim_start_matches('[').trim_end_matches(']');
        let last = h.rsplit('.').next().unwrap_or("");
        let plain = matches!(last, "dependencies" | "dev-dependencies" | "build-dependencies");
        plain && (h == last || h.starts_with("target."))
    };
    let normalized = |key: &str| key.trim().trim_matches(['"', '\'']).replace('-', "_");
    let workspace_dir = || {
        Path::new(root).ancestors().take(9).find_map(|dir| {
            let text = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
            text.lines().any(|l| l.trim() == "[workspace]").then(|| (dir.to_path_buf(), text))
        })
    };
    let from_workspace = |key: &str| -> String {
        let Some((dir, text)) = workspace_dir() else { return String::new() };
        for (header, entries) in manifest_tables(&text) {
            if header == "[workspace.dependencies]" {
                for (k, v) in &entries {
                    if normalized(k) == normalized(key) {
                        return toml_field(&v, "path").map(|p| normalize_path(&dir.join(p))).unwrap_or_default();
                    }
                }
            }
            if let Some(sub) = header.strip_prefix("[workspace.dependencies.").and_then(|h| h.strip_suffix(']')) {
                if normalized(sub) == normalized(key) {
                    return entries
                        .iter()
                        .find(|(k, _)| k == "path")
                        .map(|(_, p)| normalize_path(&dir.join(p.trim_matches(['"', '\'']))))
                        .unwrap_or_default();
                }
            }
        }
        String::new()
    };
    let mut out = Vec::new();
    for (header, entries) in manifest_tables(&text) {
        if is_dependency_table(&header) {
            for (key, value) in entries {
                let (dependency, workspace_key) = match key.split_once('.') {
                    Some((dependency, "workspace")) => (dependency.to_owned(), true),
                    Some(_) => continue,
                    None => (key.clone(), false),
                };
                if normalized(&dependency) != name {
                    continue;
                }
                if workspace_key || toml_field(&value, "workspace").as_deref() == Some("true") {
                    out.push(from_workspace(&dependency));
                } else {
                    out.push(toml_field(&value, "path").map(|p| normalize_path(&Path::new(root).join(p))).unwrap_or_default());
                }
            }
            continue;
        }
        // `[dependencies.name]` / `[target.'cfg(…)'.dev-dependencies.name]`
        let h = header.trim_start_matches('[').trim_end_matches(']');
        let Some((table, dependency)) = h.rsplit_once('.') else { continue };
        if !is_dependency_table(&format!("[{table}]")) || normalized(dependency) != name {
            continue;
        }
        let field = |k: &str| entries.iter().find(|(key, _)| key == k).map(|(_, v)| v.trim_matches(['"', '\'']).to_owned());
        if field("workspace").as_deref() == Some("true") {
            out.push(from_workspace(dependency));
        } else {
            out.push(field("path").map(|p| normalize_path(&Path::new(root).join(p))).unwrap_or_default());
        }
    }
    out.sort();
    out.dedup();
    out
}

impl PathResolver {
    fn new(graph: &CodeGraph) -> Self {
        let modules = Modules::new(graph);
        let mut roots = HashMap::new();
        let mut inline: HashMap<String, std::collections::HashSet<String>> = HashMap::new();
        let mut paths = HashMap::new();
        let mut functions: HashMap<(String, String, String), Vec<NodeId>> = HashMap::new();
        let mut types = std::collections::HashSet::new();
        let mut type_items: HashMap<(String, String, String), Vec<NodeId>> = HashMap::new();
        let mut alias_items: HashMap<(String, String, String), Vec<NodeId>> = HashMap::new();
        let mut type_names: HashMap<(String, String), usize> = HashMap::new();
        let mut methods: HashMap<(String, String, String), Vec<Method>> = HashMap::new();
        let mut visibility = HashMap::new();
        let mut bodies: HashMap<(String, String), usize> = HashMap::new();
        for (id, node) in graph.iter_nodes() {
            if node.properties.get_string("language") != Some("rust") {
                continue;
            }
            let Some(path) = node.properties.get_string("path") else { continue };
            let scope = node.properties.get_string("lexical_scope").unwrap_or("");
            let name = node.properties.get_string("name").unwrap_or("");
            let root = node.properties.get_string("rust_crate_root").unwrap_or("");
            match node.node_type {
                NodeType::CodeFile => {
                    paths.insert(id, path.to_owned());
                    roots.insert(path.to_owned(), root.to_owned());
                    let scopes: Vec<String> = node.properties.get_string("rust_inline_modules")
                        .and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
                    inline.insert(path.to_owned(), scopes.into_iter().collect());
                }
                // `extern` declarations are neither bodies nor call targets
                NodeType::Function if node.properties.get_bool("is_signature") == Some(true) => {}
                NodeType::Function => {
                    *bodies.entry((path.to_owned(), join(scope, name))).or_default() += 1;
                    let owner = node.properties.get_string("owner").unwrap_or("");
                    if owner.is_empty() {
                        functions.entry((path.to_owned(), scope.to_owned(), name.to_owned())).or_default().push(id);
                        visibility.insert(id, (
                            node.properties.get_string("visibility").unwrap_or("private").to_owned(),
                            node.properties.get_string("signature").unwrap_or("").to_owned(),
                        ));
                    } else {
                        methods.entry((root.to_owned(), owner.to_owned(), name.to_owned())).or_default().push((
                            id,
                            node.properties.get_string("rust_impl_trait").is_some(),
                            node.properties.get_string("return_type").unwrap_or("").to_owned(),
                        ));
                    }
                }
                NodeType::Class | NodeType::Interface => {
                    types.insert((path.to_owned(), scope.to_owned(), name.to_owned()));
                    type_items.entry((path.to_owned(), scope.to_owned(), name.to_owned())).or_default().push(id);
                    *type_names.entry((root.to_owned(), name.to_owned())).or_default() += 1;
                    visibility.insert(id, (
                        node.properties.get_string("visibility").unwrap_or("private").to_owned(),
                        node.properties.get_string("signature").unwrap_or("").to_owned(),
                    ));
                }
                NodeType::Type if node.properties.get_string("rust_alias_target").is_some() => {
                    alias_items.entry((path.to_owned(), scope.to_owned(), name.to_owned())).or_default().push(id);
                    visibility.insert(id, (node.properties.get_string("visibility").unwrap_or("private").to_owned(), String::new()));
                }
                _ => {}
            }
        }
        let mut uses: HashMap<(String, String), Vec<UseBinding>> = HashMap::new();
        for (_, edge) in graph.iter_edges() {
            if edge.edge_type != EdgeType::Imports {
                continue;
            }
            let Some(file) = paths.get(&edge.source_id) else { continue };
            let Some(raw) = graph.get_node(edge.target_id).ok().and_then(|m| m.properties.get_string("import_bindings")) else { continue };
            let scope = edge.properties.get_string("use_scope").unwrap_or("").to_owned();
            for binding in serde_json::from_str::<Vec<Value>>(raw).unwrap_or_default() {
                let Some(namespace) = binding["namespace"].as_str() else { continue };
                let namespace: String = namespace.chars().filter(|c| !c.is_whitespace()).collect();
                let alias = binding["alias"].as_str();
                let glob = namespace == "*" || namespace.ends_with("::*");
                let mut segments = namespace.rsplit("::");
                let last = segments.next().unwrap_or("");
                let name = match alias {
                    Some(alias) => alias.to_owned(),
                    None if last == "self" => segments.next().unwrap_or("").to_owned(),
                    None => last.to_owned(),
                };
                if !glob && (name == "_" || !identifier(&name)) {
                    continue;
                }
                uses.entry((file.clone(), scope.clone())).or_default().push(UseBinding { name, namespace, glob });
            }
        }
        let mut parents: HashMap<String, Vec<String>> = HashMap::new();
        for (source, module) in &modules.declared {
            if let Some(path) = paths.get(source) {
                if let Some(child) = modules.child(path, module) {
                    parents.entry(child).or_default().push(path.clone());
                }
            }
        }
        for list in parents.values_mut() {
            list.sort();
            list.dedup();
        }
        let editions = roots.values().filter(|r| !r.is_empty()).map(|r| (r.clone(), edition_2015(r))).collect();
        Self {
            modules,
            roots,
            inline,
            functions,
            types,
            type_items,
            alias_items,
            type_names,
            methods,
            visibility,
            bodies,
            uses,
            parents,
            editions,
            crates: Default::default(),
            own_libs: Default::default(),
            in_own_lib: Default::default(),
            looking: Default::default(),
            given: Default::default(),
            given_modules: Default::default(),
            methods_by_type: Default::default(),
            unattributed: Default::default(),
        }
    }

    /// attributes the methods of the type names that are not unique in their package to the type
    /// node their `impl` owner denotes in the method's module (unique only).
    fn attribute_ambiguous_methods(&mut self, graph: &CodeGraph) {
        let mut by_type: HashMap<(NodeId, String), Vec<Method>> = HashMap::new();
        let mut unattributed = std::collections::HashSet::new();
        for (method_id, node) in graph.iter_nodes() {
            if node.node_type != NodeType::Function || node.properties.get_string("language") != Some("rust") {
                continue;
            }
            let owner = node.properties.get_string("owner").unwrap_or("");
            let root = node.properties.get_string("rust_crate_root").unwrap_or("");
            if owner.is_empty() || self.type_names.get(&(root.to_owned(), owner.to_owned())).is_none_or(|n| *n <= 1) {
                continue;
            }
            let (Some(path), Some(name)) = (node.properties.get_string("path"), node.properties.get_string("name")) else { continue };
            let scope = node.properties.get_string("lexical_scope").unwrap_or("");
            let found = self.ctx_at(path, scope).map(|ctx| self.targets(&ctx, owner, Ns::Type)).unwrap_or_default();
            let Some(list) = self.methods.get(&(root.to_owned(), owner.to_owned(), name.to_owned())) else { continue };
            match found[..] {
                [t] => {
                    if let Some(m) = list.iter().find(|m| m.0 == method_id) {
                        by_type.entry((t, name.to_owned())).or_default().push(m.clone());
                    }
                }
                _ => {
                    unattributed.insert((root.to_owned(), owner.to_owned()));
                }
            }
        }
        self.methods_by_type = by_type;
        self.unattributed = unattributed;
    }

    /// the methods `name` of the type node `t`: by (package, type name) when the name is unique in
    /// the package, else by the type node; `None` when undecidable (an `impl` of that name not attributed).
    fn methods_for(&self, t: NodeId, name: &str, graph: &CodeGraph) -> Option<Option<&Vec<Method>>> {
        let (root, ty) = Self::type_key(t, graph)?;
        match self.type_names.get(&(root.clone(), ty.clone())) {
            Some(1) => Some(self.methods.get(&(root, ty, name.to_owned()))),
            _ if self.unattributed.contains(&(root, ty)) => None,
            _ => Some(self.methods_by_type.get(&(t, name.to_owned()))),
        }
    }

    fn items(&self, ns: Ns) -> &HashMap<(String, String, String), Vec<NodeId>> {
        match ns {
            Ns::Value => &self.functions,
            Ns::Type => &self.type_items,
            Ns::Alias => &self.alias_items,
        }
    }

    fn entries(&self, file: &str) -> Vec<Module> {
        let Some(root) = self.roots.get(file).filter(|r| !r.is_empty()) else { return Vec::new() };
        let mut entries = self.modules.entries_of(root, file);
        entries.sort();
        entries.dedup();
        entries.into_iter().map(|file| Module { file, inline: Vec::new() }).collect()
    }

    /// the extern crate `name` of the package of `file` (2018+ editions): the library entry of
    /// the only dependency of that name, when it is a `path` dependency of the repository. A crates.io dependency,
    /// several dependencies of that name, or a library outside the graph give nothing.
    fn extern_crate(&self, file: &str, name: &str) -> Vec<Module> {
        let Some(root) = self.roots.get(file).filter(|r| !r.is_empty()) else { return Vec::new() };
        if self.editions.get(root) != Some(&Some(false)) || !identifier(name) {
            return Vec::new();
        }
        // the package's own library, for its other targets (tests/, examples/, benches/,
        // binaries), never inside the library itself; a dependency of the same name makes the name ambiguous. Checked
        // before the per-package cache below, which does not depend on the file.
        if let Some(entry) = self.own_library(root, file, name) {
            return if dependency_dirs(root, name).is_empty() { vec![Module { file: entry, inline: Vec::new() }] } else { Vec::new() };
        }
        let key = (root.clone(), name.to_owned());
        if let Some(found) = self.crates.borrow().get(&key) {
            return found.clone();
        }
        let dirs = dependency_dirs(root, name);
        let found = match dirs.as_slice() {
            [dir] if !dir.is_empty() => {
                let declared = std::fs::read_to_string(Path::new(dir).join("Cargo.toml")).ok().and_then(|text| {
                    manifest_tables(&text)
                        .into_iter()
                        .find(|(h, _)| h == "[lib]")
                        .and_then(|(_, entries)| entries.into_iter().find(|(k, _)| k == "path"))
                        .map(|(_, p)| normalize_path(&Path::new(dir).join(p.trim_matches(['"', '\'']))))
                });
                let entry = declared.unwrap_or_else(|| normalize_path(&Path::new(dir).join("src").join("lib.rs")));
                if self.modules.files.contains_key(&entry) && self.roots.get(&entry).is_some_and(|r| r == dir) {
                    vec![Module { file: entry, inline: Vec::new() }]
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        };
        self.crates.borrow_mut().insert(key, found.clone());
        found
    }

    /// the library entry of the package of `file` when `name` is the library's crate name
    /// (`[lib] name`, else the package name with `-` read as `_`) and `file` is not part of the library itself (rustc:
    /// integration tests, examples, benchmarks and binaries link the library as an extern crate of that name).
    fn own_library(&self, root: &str, file: &str, name: &str) -> Option<String> {
        let library = self.own_libs.borrow_mut().entry(root.to_owned()).or_insert_with(|| {
            let text = std::fs::read_to_string(Path::new(root).join("Cargo.toml")).ok()?;
            let tables = manifest_tables(&text);
            let value = |header: &str, key: &str| {
                tables
                    .iter()
                    .find(|(h, _)| h == header)
                    .and_then(|(_, entries)| entries.iter().find(|(k, _)| k == key))
                    .map(|(_, v)| v.trim_matches(['"', '\'']).to_owned())
            };
            let lib_name = value("[lib]", "name").or_else(|| value("[package]", "name").map(|n| n.replace('-', "_")))?;
            let entry = value("[lib]", "path")
                .map(|p| normalize_path(&Path::new(root).join(p)))
                .unwrap_or_else(|| normalize_path(&Path::new(root).join("src").join("lib.rs")));
            (self.modules.files.contains_key(&entry) && self.roots.get(&entry).map(String::as_str) == Some(root))
                .then_some((lib_name, entry))
        }).clone();
        let (lib_name, entry) = library?;
        if lib_name != name {
            return None;
        }
        // inside the library its own name is not in the extern prelude
        let inside = *self
            .in_own_lib
            .borrow_mut()
            .entry(file.to_owned())
            .or_insert_with(|| self.modules.entries_of(root, file).contains(&entry));
        (!inside).then_some(entry)
    }

    fn parent_modules(&self, module: &Module) -> Vec<Module> {
        if let Some((_, rest)) = module.inline.split_last() {
            return vec![Module { file: module.file.clone(), inline: rest.to_vec() }];
        }
        self.parents.get(&module.file).into_iter().flatten()
            .map(|file| Module { file: file.clone(), inline: Vec::new() }).collect()
    }

    /// `a` is `b` or nested in it along every declared parent chain.
    fn descends(&self, a: &Module, b: &Module, depth: usize) -> bool {
        if a == b {
            return true;
        }
        let parents = self.parent_modules(a);
        depth < MAX_DEPTH && !parents.is_empty() && parents.iter().all(|p| self.descends(p, b, depth + 1))
    }

    fn uses_at(&self, file: &str, scope: &str) -> &[UseBinding] {
        self.uses.get(&(file.to_owned(), scope.to_owned())).map(Vec::as_slice).unwrap_or(&[])
    }

    fn child_modules(&self, module: &Module, segment: &str, depth: usize) -> Vec<Module> {
        if depth > MAX_DEPTH || !identifier(segment) {
            return Vec::new();
        }
        const MODULE: u8 = 255;
        let known = (module.clone(), segment.to_owned());
        if let Some(found) = self.given_modules.borrow().get(&known) {
            return found.clone();
        }
        let top = self.looking.borrow().is_empty();
        let key = (module.clone(), segment.to_owned(), MODULE);
        if !self.looking.borrow_mut().insert(key.clone()) {
            return Vec::new();
        }
        let out = self.child_modules_of(module, segment, depth);
        self.looking.borrow_mut().remove(&key);
        if top {
            self.given_modules.borrow_mut().insert(known, out.clone());
        }
        out
    }

    fn child_modules_of(&self, module: &Module, segment: &str, depth: usize) -> Vec<Module> {
        let mut out = Vec::new();
        if self.inline.get(&module.file).is_some_and(|s| s.contains(&join(&module.scope(), segment))) {
            let mut inline = module.inline.clone();
            inline.push(segment.to_owned());
            out.push(Module { file: module.file.clone(), inline });
        }
        if module.inline.is_empty() {
            if let Some(file) = self.modules.child(&module.file, segment) {
                out.push(Module { file, inline: Vec::new() });
            }
        }
        for binding in self.uses_at(&module.file, &module.scope()) {
            if !binding.glob && binding.name == segment {
                out.extend(self.use_target(module, &binding.namespace, Ns::Value, depth + 1).0);
            }
        }
        // `use p::*` imports the child modules of `p` into a descendant of `p`
        if out.is_empty() {
            for binding in self.uses_at(&module.file, &module.scope()).iter().filter(|b| b.glob) {
                let Some(prefix) = binding.namespace.strip_suffix("::*").filter(|p| !p.is_empty()) else { continue };
                for source in self.use_target(module, prefix, Ns::Value, depth + 1).0 {
                    if self.descends(module, &source, 0) {
                        out.extend(self.child_modules(&source, segment, depth + 1));
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Modules and items (of `ns`) a `use` path written in `module` names.
    fn use_target(&self, module: &Module, namespace: &str, ns: Ns, depth: usize) -> (Vec<Module>, Vec<NodeId>) {
        let segments: Vec<&str> = namespace.split("::").collect();
        if depth > MAX_DEPTH || segments[1..].iter().any(|s| s.is_empty()) {
            return (Vec::new(), Vec::new());
        }
        let (start, rest): (Vec<Module>, &[&str]) = match segments[0] {
            "" => match self.editions.get(self.roots.get(&module.file).map(String::as_str).unwrap_or("")) {
                Some(Some(true)) => (self.entries(&module.file), &segments[1..]),
                _ => return (Vec::new(), Vec::new()),
            },
            "crate" | "self" | "super" => (vec![module.clone()], &segments[..]),
            head => match self.editions.get(self.roots.get(&module.file).map(String::as_str).unwrap_or("")) {
                // 2015: `use` paths are relative to the crate root.
                Some(Some(true)) => (self.entries(&module.file), &segments[..]),
                Some(Some(false)) => {
                    if !identifier(head) || segments[1..].first().is_some_and(|s| matches!(*s, "crate" | "self" | "super")) {
                        return (Vec::new(), Vec::new());
                    }
                    let mut heads = self.child_modules(module, head, depth + 1);
                    if heads.is_empty() {
                        // a path dependency of the package (extern prelude)
                        heads = self.extern_crate(&module.file, head);
                    }
                    (heads, &segments[1..])
                }
                _ => return (Vec::new(), Vec::new()),
            },
        };
        self.walk(&start, rest, ns, depth)
    }

    /// Follows `crate`/`self`/`super` prefixes of `rest` from `start`, then module segments,
    /// then the last segment as module and as item of `ns`.
    fn walk(&self, start: &[Module], rest: &[&str], ns: Ns, depth: usize) -> (Vec<Module>, Vec<NodeId>) {
        let mut current: Vec<Module> = start.to_vec();
        let mut rest = rest;
        if let Some(first) = rest.first() {
            match *first {
                "crate" => {
                    current = current.iter().flat_map(|m| self.entries(&m.file)).collect();
                    rest = &rest[1..];
                }
                "self" => rest = &rest[1..],
                "super" => {
                    while rest.first() == Some(&"super") {
                        current = current.iter().flat_map(|m| self.parent_modules(m)).collect();
                        rest = &rest[1..];
                    }
                }
                _ => {}
            }
        }
        current.sort();
        current.dedup();
        let Some((last, middle)) = rest.split_last() else { return (current, Vec::new()) };
        for segment in middle {
            current = current.iter().flat_map(|m| self.child_modules(m, segment, depth + 1)).collect();
            current.sort();
            current.dedup();
        }
        if *last == "self" {
            return (current, Vec::new());
        }
        let modules = current.iter().flat_map(|m| self.child_modules(m, last, depth + 1)).collect();
        let mut values: Vec<NodeId> = current.iter().flat_map(|m| self.item(m, last, ns, depth + 1)).collect();
        values.sort_unstable();
        values.dedup();
        (modules, values)
    }

    /// Items of `ns` `name` denotes in `module`: its own items and explicit `use`s, else the
    /// items its globs import.
    fn item(&self, module: &Module, name: &str, ns: Ns, depth: usize) -> Vec<NodeId> {
        if depth > MAX_DEPTH || !identifier(name) {
            return Vec::new();
        }
        let key = (module.clone(), name.to_owned(), ns as u8);
        let top = self.looking.borrow().is_empty();
        if let Some(found) = self.given.borrow().get(&key) {
            return found.clone();
        }
        if !self.looking.borrow_mut().insert(key.clone()) {
            return Vec::new();
        }
        let out = self.item_of(module, name, ns, depth);
        self.looking.borrow_mut().remove(&key);
        if top {
            self.given.borrow_mut().insert(key, out.clone());
        }
        out
    }

    fn item_of(&self, module: &Module, name: &str, ns: Ns, depth: usize) -> Vec<NodeId> {
        let scope = module.scope();
        let mut out: Vec<NodeId> = self.items(ns).get(&(module.file.clone(), scope.clone(), name.to_owned())).cloned().unwrap_or_default();
        for binding in self.uses_at(&module.file, &scope) {
            if !binding.glob && binding.name == name {
                out.extend(self.use_target(module, &binding.namespace, ns, depth + 1).1);
            }
        }
        // An explicit item of the module (a tuple struct is a value too) shadows its globs.
        if out.is_empty() && !self.shadows_globs(ns, &(module.file.clone(), scope.clone(), name.to_owned())) {
            out = self.glob_values(module, self.uses_at(&module.file, &scope), name, ns, depth);
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// An item of another kind with that name, which hides what the globs of its scope bring: a type for a function (a tuple
    /// struct is a value too) or an alias, an alias for a type.
    fn shadows_globs(&self, ns: Ns, key: &(String, String, String)) -> bool {
        match ns {
            Ns::Value | Ns::Alias => self.types.contains(key),
            Ns::Type => self.alias_items.contains_key(key),
        }
    }

    fn glob_values(&self, importer: &Module, bindings: &[UseBinding], name: &str, ns: Ns, depth: usize) -> Vec<NodeId> {
        let mut out = Vec::new();
        for binding in bindings.iter().filter(|b| b.glob) {
            let prefix = binding.namespace.strip_suffix("::*").unwrap_or("");
            if prefix.is_empty() {
                continue;
            }
            for source in self.use_target(importer, prefix, Ns::Value, depth + 1).0 {
                let defined: Vec<NodeId> = self.items(ns).get(&(source.file.clone(), source.scope(), name.to_owned()))
                    .into_iter().flatten().copied().filter(|id| self.visible(*id, &source, importer)).collect();
                if !defined.is_empty() {
                    out.extend(defined);
                } else if self.descends(importer, &source, 0) {
                    // A `use` of `source` (visibility not recorded) is visible to its descendants.
                    out.extend(self.item(&source, name, ns, depth + 1));
                }
            }
        }
        out
    }

    /// Whether the item `id` defined in `module` can be imported by a glob of `importer`.
    fn visible(&self, id: NodeId, module: &Module, importer: &Module) -> bool {
        let Some((visibility, signature)) = self.visibility.get(&id) else { return false };
        let signature: String = signature.chars().filter(|c| !c.is_whitespace()).collect();
        if signature.starts_with("pub(in") || signature.starts_with("pub(self)") {
            return self.descends(importer, module, 0);
        }
        match visibility.as_str() {
            "public" | "internal" => true,
            "protected" => {
                let parents = self.parent_modules(module);
                !parents.is_empty() && parents.iter().all(|p| self.descends(importer, p, 0))
            }
            _ => self.descends(importer, module, 0),
        }
    }

    /// Context of a site in the function `name` (lexical scope `scope`) of `file`.
    fn ctx(&self, file: &str, scope: &str, name: &str) -> Option<Ctx> {
        let mut ctx = self.ctx_at(file, scope)?;
        let body = join(scope, name);
        let unique = self.bodies.get(&(file.to_owned(), body.clone())) == Some(&1);
        ctx.scopes.insert(0, (body, unique));
        Some(ctx)
    }

    /// Context of a site whose innermost scope is `scope` (a module or a fn body).
    fn ctx_at(&self, file: &str, scope: &str) -> Option<Ctx> {
        let inline = self.inline.get(file)?;
        let segments: Vec<&str> = if scope.is_empty() { Vec::new() } else { scope.split("::").collect() };
        let mut module = Vec::new();
        let mut in_function = false;
        for (i, segment) in segments.iter().enumerate() {
            if inline.contains(&segments[..=i].join("::")) {
                if in_function {
                    return None; // a module inside a fn body (anonymous block module)
                }
                module.push((*segment).to_owned());
            } else {
                in_function = true;
            }
        }
        let module = Module { file: file.to_owned(), inline: module };
        let module_scope = module.scope();
        let unique = |s: &str| self.bodies.get(&(file.to_owned(), s.to_owned())) == Some(&1);
        let mut scopes = Vec::new();
        let mut current = scope.to_owned();
        while current != module_scope {
            scopes.push((current.clone(), unique(&current)));
            current = current.rsplit_once("::").map(|(p, _)| p.to_owned()).unwrap_or_default();
        }
        scopes.push((module_scope, true));
        Some(Ctx { module, scopes })
    }

    /// Something in a fn-body scope of `ctx` that could shadow `name`.
    fn shadowed_in_body(&self, ctx: &Ctx, scope: &str, name: &str) -> bool {
        let file = &ctx.module.file;
        self.uses_at(file, scope).iter().any(|b| b.glob || b.name == name)
            || self.functions.contains_key(&(file.clone(), scope.to_owned(), name.to_owned()))
            || self.types.contains(&(file.clone(), scope.to_owned(), name.to_owned()))
            || self.alias_items.contains_key(&(file.clone(), scope.to_owned(), name.to_owned()))
            || self.inline.get(file).is_some_and(|s| s.contains(&join(scope, name)))
    }

    /// Targets of a direct call site `callee` (a plain name or a `::` path) in `ctx`.
    fn call_targets(&self, ctx: &Ctx, callee: &str) -> Vec<NodeId> {
        self.targets(ctx, callee, Ns::Value)
    }

    /// Items of `ns` a plain name or a `::` path written in `ctx` denotes.
    fn targets(&self, ctx: &Ctx, callee: &str, ns: Ns) -> Vec<NodeId> {
        let callee: String = callee.chars().filter(|c| !c.is_whitespace()).collect();
        let mut segments: Vec<&str> = callee.split("::").collect();
        if segments.len() > 1 && segments.last().is_some_and(|s| s.starts_with('<')) {
            segments.pop(); // turbofish `f::<T>`
        }
        if segments.iter().any(|s| !identifier(s)) {
            return Vec::new();
        }
        let module = &ctx.module;
        let body_scopes = &ctx.scopes[..ctx.scopes.len() - 1];
        if segments.len() == 1 {
            let name = segments[0];
            for (scope, unique) in body_scopes {
                if !self.shadowed_in_body(ctx, scope, name) {
                    continue;
                }
                if !unique {
                    return Vec::new();
                }
                let mut out: Vec<NodeId> = self.items(ns).get(&(module.file.clone(), scope.clone(), name.to_owned())).cloned().unwrap_or_default();
                let bindings = self.uses_at(&module.file, scope);
                for binding in bindings.iter().filter(|b| !b.glob && b.name == name) {
                    out.extend(self.use_target(module, &binding.namespace, ns, 0).1);
                }
                if out.is_empty() && !self.shadows_globs(ns, &(module.file.clone(), scope.clone(), name.to_owned())) {
                    out = self.glob_values(module, bindings, name, ns, 0);
                }
                // Whatever binds the name here (or may: a glob of unknown content, a type) decides.
                out.sort_unstable();
                out.dedup();
                return out;
            }
            return self.item(module, name, ns, 0);
        }
        let start = match segments[0] {
            "crate" | "self" | "super" => vec![module.clone()],
            _ if matches!(segments[1], "crate" | "self" | "super") => return Vec::new(),
            head => {
                let mut start = None;
                for (scope, unique) in body_scopes {
                    if self.shadowed_in_body(ctx, scope, head) {
                        if !unique || self.uses_at(&module.file, scope).iter().any(|b| b.glob)
                            || self.types.contains(&(module.file.clone(), scope.clone(), head.to_owned()))
                            || self.inline.get(&module.file).is_some_and(|s| s.contains(&join(scope, head)))
                        {
                            return Vec::new();
                        }
                        let mut found = Vec::new();
                        for binding in self.uses_at(&module.file, scope).iter().filter(|b| b.name == head) {
                            found.extend(self.use_target(module, &binding.namespace, Ns::Value, 0).0);
                        }
                        start = Some(found);
                        break;
                    }
                }
                match start {
                    Some(found) => return self.walk(&found, &segments[1..], ns, 0).1,
                    None => {
                        let mut found = self.child_modules(module, head, 0);
                        if found.is_empty() && !self.types.contains(&(module.file.clone(), module.scope(), head.to_owned())) {
                            // a path dependency of the package (extern prelude)
                            found = self.extern_crate(&module.file, head);
                        }
                        return self.walk(&found, &segments[1..], ns, 0).1;
                    }
                }
            }
        };
        self.walk(&start, &segments, ns, 0).1
    }

    /// the only Class node (struct/enum/union) a type path written in `ctx` denotes; `Self` is the
    /// owner of the method around the site.
    fn struct_type(&self, ctx: &Ctx, path: &str, owner: &str, graph: &CodeGraph) -> Option<NodeId> {
        let path = if path == "Self" {
            if owner.is_empty() || owner == "Self" {
                return None;
            }
            owner
        } else {
            path
        };
        let found = self.targets(ctx, path, Ns::Type);
        let [id] = found[..] else { return None };
        graph.get_node(id).ok().filter(|n| n.node_type == NodeType::Class).map(|_| id)
    }

    /// the only inherent method or associated fn `name` of the type node `t` (no method of an
    /// `impl Trait for` the type has that name); also for a type name not unique in its package.
    fn inherent_of(&self, t: NodeId, name: &str, graph: &CodeGraph) -> Option<&Method> {
        match self.methods_for(t, name, graph)??.as_slice() {
            [method] if !method.1 => Some(method),
            _ => None,
        }
    }

    /// (package root, name) of a type node.
    fn type_key(ty: NodeId, graph: &CodeGraph) -> Option<(String, String)> {
        let node = graph.get_node(ty).ok()?;
        let root = node.properties.get_string("rust_crate_root").filter(|r| !r.is_empty())?;
        Some((root.to_owned(), node.properties.get_string("name")?.to_owned()))
    }

    /// a written type without references, lifetimes and `mut`, and its path without generic arguments.
    fn bare_type(text: &str) -> &str {
        let mut rt = text.trim();
        while let Some(rest) = rt.strip_prefix('&') {
            rt = rest.trim_start();
            if rt.starts_with('\'') {
                rt = rt.split_once(char::is_whitespace).map(|(_, r)| r.trim_start()).unwrap_or("");
            }
            rt = rt.strip_prefix("mut ").map(str::trim_start).unwrap_or(rt);
        }
        rt
    }

    /// the struct/enum a type written in the item `item` (its file and scope) denotes: `Self`/the
    /// type itself keep `current`; a type parameter of the item or of `current` is unknown.
    fn written_type(&self, item: NodeId, text: &str, current: Option<NodeId>, graph: &CodeGraph) -> Option<NodeId> {
        let rt = Self::bare_type(text);
        let base = rt.split('<').next().unwrap_or("").trim();
        if let Some(cur) = current {
            let (_, name) = Self::type_key(cur, graph)?;
            if base == "Self" || base == name {
                return Some(cur);
            }
            let generics = graph.get_node(cur).ok()?.properties.get_string("type_parameters").unwrap_or("").to_owned();
            if generics.split(',').any(|g| g.trim() == base) {
                return None;
            }
        }
        if base.is_empty() || base == "Self" {
            return None;
        }
        let node = graph.get_node(item).ok()?;
        let p = &node.properties;
        let (path, scope) = (p.get_string("path")?, p.get_string("lexical_scope").unwrap_or(""));
        let ctx = if node.node_type == NodeType::Function { self.ctx(path, scope, p.get_string("name")?)? } else { self.ctx_at(path, scope)? };
        let owner = p.get_string("owner").unwrap_or("");
        self.struct_type(&ctx, base, owner, graph)
    }

    /// the `macro_rules!` an item-level invocation `name!` at `line` of `file` (scope `scope`)
    /// uses: the same file earlier in an enclosing module, else the only `#[macro_export]` one of the package (not a
    /// `std` macro name, not bound by a `use` of the file).
    fn item_macro_def<'d>(&self, defs: &'d [MacroDef], file: &str, root: &str, scope: &str, name: &str, line: i64) -> Option<&'d MacroDef> {
        let encloses = |s: &str| s.is_empty() || scope == s || scope.starts_with(&format!("{s}::"));
        let local: Vec<&MacroDef> = defs.iter().filter(|d| d.name == name && d.path == file && d.line < line && encloses(&d.scope)).collect();
        match local.as_slice() {
            [one] => return Some(one),
            [] => {}
            _ => return None,
        }
        if STD_MACROS.contains(&name) || root.is_empty() {
            return None;
        }
        if self.uses.iter().any(|((f, _), bindings)| f == file && bindings.iter().any(|b| b.name == name)) {
            return None;
        }
        // a `#[macro_export]` macro is visible in the crate targets that compile its file:
        // the invocation's targets must be known and all compile the one macro of that name they share
        let targets = |path: &str| -> Vec<String> { self.modules.targets_of(root, path) };
        let mine = targets(file);
        if mine.is_empty() {
            return None;
        }
        let same: Vec<(&MacroDef, Vec<String>)> = defs
            .iter()
            .filter(|d| d.name == name && d.root == root)
            .map(|d| (d, targets(&d.path)))
            .filter(|(_, t)| t.iter().any(|e| mine.contains(e)))
            .collect();
        match same.as_slice() {
            [(one, theirs)] if one.exported && mine.iter().all(|e| theirs.contains(e)) => Some(one),
            _ => None,
        }
    }
}

/// a metavariable binding (`$x`, fragment, top-level token range).
type MacroBind = (String, String, usize, usize);

/// the outcome of one `macro_rules!` rule on an invocation.
enum RuleMatch {
    One(Vec<MacroBind>),
    None,
    Undecidable,
}

/// a matcher run over the top-level tokens of an invocation (`toks`: `[class, text]`;
/// `ext`: the end of the `expr` fragment starting at each position, -1 none, null not computed), as rustc's macro
/// parser: every way to match is followed; a fragment it cannot decide makes the rule undecidable.
struct MacroMatch<'a> {
    toks: &'a [Value],
    ext: &'a [Value],
    steps: usize,
}

impl MacroMatch<'_> {
    fn class(&self, i: usize) -> &str {
        self.toks[i][0].as_str().unwrap_or("")
    }

    fn separator(&self, i: usize) -> bool {
        self.class(i) == "p" && matches!(self.toks[i][1].as_str(), Some("," | ";" | "=>"))
    }

    /// The ends (and bindings) of every match of `elems` from `pos`; Err: undecidable.
    fn seq(&mut self, elems: &[Value], pos: usize, binds: Vec<MacroBind>) -> Result<Vec<(usize, Vec<MacroBind>)>, ()> {
        let Some((e, rest)) = elems.split_first() else { return Ok(vec![(pos, binds)]) };
        self.steps += 1;
        if self.steps > 10_000 {
            return Err(());
        }
        let n = self.toks.len();
        if let Some(lit) = e["l"].as_str() {
            if pos >= n {
                return Ok(Vec::new());
            }
            let Some(text) = self.toks[pos][1].as_str() else { return Err(()) };
            return if text == lit && !self.class(pos).starts_with('g') { self.seq(rest, pos + 1, binds) } else { Ok(Vec::new()) };
        }
        if let (Some(var), Some(frag)) = (e["v"].as_str(), e["f"].as_str()) {
            let end = match frag {
                "ident" => (pos < n && self.class(pos) == "w" && self.toks[pos][1].as_str() != Some("_")).then_some(pos + 1),
                "tt" => (pos < n).then_some(pos + 1),
                "block" => (pos < n && self.class(pos) == "g{").then_some(pos + 1),
                "expr" => {
                    if pos >= n || self.separator(pos) {
                        None
                    } else {
                        match self.ext[pos].as_i64() {
                            Some(e) if e > pos as i64 => Some(e as usize),
                            _ => return Err(()),
                        }
                    }
                }
                _ => return Err(()),
            };
            let Some(end) = end else { return Ok(Vec::new()) };
            let mut binds = binds;
            binds.push((var.to_owned(), frag.to_owned(), pos, end));
            return self.seq(rest, end, binds);
        }
        if let (Some(inner), Some(op)) = (e["r"].as_array(), e["o"].as_str()) {
            let sep = e["s"].as_str();
            return self.repeat(inner, sep, op, rest, pos, 0, binds);
        }
        Err(())
    }

    #[allow(clippy::too_many_arguments)]
    fn repeat(&mut self, inner: &[Value], sep: Option<&str>, op: &str, rest: &[Value], pos: usize, count: usize, binds: Vec<MacroBind>) -> Result<Vec<(usize, Vec<MacroBind>)>, ()> {
        let mut out = Vec::new();
        if !(op == "+" && count == 0) {
            out.extend(self.seq(rest, pos, binds.clone())?);
        }
        if op == "?" && count == 1 {
            return Ok(out);
        }
        let mut start = pos;
        if count > 0 {
            if let Some(sep) = sep {
                if start < self.toks.len() && self.toks[start][1].as_str() == Some(sep) && self.class(start) == "p" {
                    start += 1;
                } else {
                    return Ok(out);
                }
            }
        }
        for (next, b) in self.seq(inner, start, binds)? {
            if next > pos {
                out.extend(self.repeat(inner, sep, op, rest, next, count + 1, b)?);
            }
        }
        Ok(out)
    }

    fn rule(&mut self, elems: &[Value]) -> RuleMatch {
        match self.seq(elems, 0, Vec::new()) {
            Err(()) => RuleMatch::Undecidable,
            Ok(all) => {
                let mut complete: Vec<Vec<MacroBind>> = all.into_iter().filter(|(p, _)| *p == self.toks.len()).map(|(_, b)| b).collect();
                complete.sort();
                complete.dedup();
                match complete.len() {
                    0 => RuleMatch::None,
                    1 => RuleMatch::One(complete.pop().unwrap()),
                    _ => RuleMatch::Undecidable,
                }
            }
        }
    }
}

/// whether the site `info` (token `tok` of the invocation `shape`) is an evaluated `expr`/
/// `block` fragment of the rule rustc selects for that invocation, with the conditions on the callee `first`.
fn rule_proves_site(def: &MacroDef, shape: &Value, info: &Value, first: &str) -> bool {
    let (Some(toks), Some(ext), Some(tok)) = (shape["toks"].as_array(), shape["ext"].as_array(), info["tok"].as_u64()) else { return false };
    if info["nested"].as_bool() != Some(false) || info["bound"].as_bool() != Some(false) || toks.len() != ext.len() {
        return false;
    }
    let tok = tok as usize;
    let mut selected = None;
    for rule in &def.rules {
        let Some(matcher) = rule["matcher"].as_array() else { return false };
        let mut m = MacroMatch { toks, ext, steps: 0 };
        match m.rule(matcher) {
            RuleMatch::None => continue,
            RuleMatch::Undecidable => return false,
            RuleMatch::One(binds) => {
                selected = Some((rule, binds));
                break;
            }
        }
    }
    let Some((rule, binds)) = selected else { return false };
    if rule["blocked"].as_bool() != Some(false) || statement_macro_blocks(rule) || rule["declared"].as_array().is_some_and(|x| x.iter().any(|v| v.as_str() == Some(first))) {
        return false;
    }
    // the callee is not a name the invocation passes as a word fragment (`fn $name`, a local of the transcriber)
    let word = |i: usize| toks[i][0].as_str() == Some("w") && toks[i][1].as_str() == Some(first);
    if binds.iter().any(|(_, frag, s, e)| (frag != "expr" && frag != "block" && (*s..*e).any(word)) || (e - s == 1 && word(*s))) {
        return false;
    }
    let eval: Vec<&str> = rule["evalVars"].as_array().map(|v| v.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    binds.iter().any(|(var, frag, s, e)| matches!(frag.as_str(), "expr" | "block") && *s <= tok && tok < *e && eval.contains(&var.as_str()))
}

/// point 4b (author decision 2026-10-28): a rule whose transcriber invokes, in statement or
/// item position, a macro that is not a std macro declaring no item proves no site (the macro may declare the callee's
/// name; refuses the same expansion). A rule without the list (older graph) is refused too.
fn statement_macro_blocks(rule: &Value) -> bool {
    match rule["stmtMacros"].as_array() {
        Some(names) => names.iter().any(|n| !n.as_str().is_some_and(std_without_items)),
        None => true,
    }
}

/// `resolver` of the Calls edges of the sites of a declarative expansion.
pub(crate) const MACRO_EXPAND_RESOLVER: &str = "rust_macro_expand_v1";
/// depth of nested expansions (the item-level invocation is 1), text per level, expansions.
const EXPAND_DEPTH: usize = 4;
const EXPAND_TEXT: usize = 64 * 1024;
const EXPAND_COUNT: usize = 64;
/// std macros that never declare items (all of `STD_MACROS` except `include!` and `thread_local!`).
fn std_without_items(name: &str) -> bool {
    STD_MACROS.contains(&name) && !matches!(name, "include" | "thread_local")
}

/// Where a character of an expansion comes from: the transcriber, or a top-level token of the item-level
/// invocation (index, offset in its text).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Origin {
    Transcriber,
    Arg(usize, usize),
    Other,
}

/// An expansion text with the origin of every range.
#[derive(Default)]
struct OText {
    s: String,
    segs: Vec<(usize, usize, Origin)>,
}

impl OText {
    fn push(&mut self, text: &str, origin: Origin) {
        let start = self.s.len();
        self.s.push_str(text);
        if !text.is_empty() {
            self.segs.push((start, self.s.len(), origin));
        }
    }

    fn push_slice(&mut self, src: &OText, from: usize, to: usize) {
        for &(s, e, o) in &src.segs {
            let (a, b) = (s.max(from), e.min(to));
            if a < b {
                let o = match o {
                    Origin::Arg(t, off) => Origin::Arg(t, off + (a - s)),
                    other => other,
                };
                self.push(&src.s[a..b], o);
            }
        }
    }

    fn origin(&self, at: usize) -> Origin {
        match self.segs.iter().find(|(s, e, _)| *s <= at && at < *e) {
            Some(&(s, _, Origin::Arg(t, off))) => Origin::Arg(t, off + (at - s)),
            Some(&(_, _, o)) => o,
            None => Origin::Other,
        }
    }
}

/// the expansion of one item-level invocation (rustc's rule selection, substitution,
/// nested invocations up to `EXPAND_DEPTH`).
struct Expander<'a> {
    resolver: &'a PathResolver,
    defs: &'a [MacroDef],
    file: &'a str,
    root: &'a str,
    scope: &'a str,
    line: i64,
    expansions: usize,
    failed: bool,
    blocked: bool,
    bound: std::collections::HashSet<String>,
    /// call sites: callee, origin, depth
    sites: Vec<(String, Origin, usize)>,
}

enum Expanded {
    Yes,
    Opaque,
}

impl Expander<'_> {
    /// Expands `def` invoked with the tokens `ranges` of `text` (shape `toks`/`ext`) in `position`.
    #[allow(clippy::too_many_arguments)]
    fn expand(&mut self, def: &MacroDef, text: &OText, ranges: &[(usize, usize)], toks: &[Value], ext: &[Value], position: codegraph_rust::expand::Position, depth: usize) -> Expanded {
        if toks.len() != ext.len() || toks.len() != ranges.len() {
            return Expanded::Opaque;
        }
        let mut selected = None;
        for rule in &def.rules {
            let Some(matcher) = rule["matcher"].as_array() else { return Expanded::Opaque };
            let mut m = MacroMatch { toks, ext, steps: 0 };
            match m.rule(matcher) {
                RuleMatch::None => continue,
                RuleMatch::Undecidable => return Expanded::Opaque,
                RuleMatch::One(binds) => {
                    selected = Some((rule, matcher, binds));
                    break;
                }
            }
        }
        let Some((rule, matcher, binds)) = selected else { return Expanded::Opaque };
        let Some(transcriber) = rule["transcriber"].as_array() else { return Expanded::Opaque };
        let mut repeating = std::collections::HashSet::new();
        for e in matcher {
            if let Some(inner) = e["r"].as_array() {
                repeating.extend(inner.iter().filter_map(|v| v["v"].as_str().map(str::to_owned)));
            }
        }
        let mut out = OText::default();
        let same_file = def.path == self.file;
        if substitute(transcriber, &binds, None, &repeating, text, ranges, same_file, &mut out).is_err() || out.s.len() > EXPAND_TEXT {
            return Expanded::Opaque;
        }
        self.read(&out, position, depth);
        Expanded::Yes
    }

    /// Reads an expansion (or the arguments of an evaluating std macro) and follows its invocations.
    fn read(&mut self, out: &OText, position: codegraph_rust::expand::Position, depth: usize) {
        use codegraph_rust::expand::{analyze, Position};
        let Some(facts) = analyze(&out.s, position) else {
            // unreadable: no sites; in statement/item position it may declare names around it
            if matches!(position, Position::Item | Position::Stmt) {
                self.failed = true;
            }
            return;
        };
        self.blocked |= facts.blocked;
        self.bound.extend(facts.bound);
        for call in facts.calls {
            self.sites.push((call.callee, out.origin(call.at), depth));
        }
        for inv in facts.invocations {
            self.nested(&inv, out, depth);
        }
    }

    fn nested(&mut self, inv: &codegraph_rust::expand::Invocation, text: &OText, depth: usize) {
        use codegraph_rust::expand::{Position, EVALUATING_MACROS, PATTERN_MACROS};
        let def = self.resolver.item_macro_def(self.defs, self.file, self.root, self.scope, &inv.name, self.line);
        if let Some(d) = def {
            if depth + 1 > EXPAND_DEPTH {
                self.failed = true;
                return;
            }
            self.expansions += 1;
            if self.expansions > EXPAND_COUNT {
                self.failed = true;
                return;
            }
            if let (Some(toks), Some(ext)) = (inv.shape["toks"].as_array(), inv.shape["ext"].as_array()) {
                if let Expanded::Yes = self.expand(d, text, &inv.ranges, toks, ext, inv.position, depth + 1) {
                    return;
                }
            }
        } else if STD_MACROS.contains(&inv.name.as_str()) && EVALUATING_MACROS.contains(&inv.name.as_str()) && inv.position != Position::Item {
            // the arguments of an evaluating std macro are expressions (`matches!`: only the first)
            let (from, mut to) = inv.args;
            if PATTERN_MACROS.contains(&inv.name.as_str()) {
                if let Some(toks) = inv.shape["toks"].as_array() {
                    if let Some(k) = toks.iter().position(|t| t[0] == "p" && t[1] == ",") {
                        to = inv.ranges[k].0;
                    }
                }
            }
            if from < to && to <= text.s.len() {
                let mut sub = OText::default();
                sub.push_slice(text, from, to);
                self.read(&sub, Position::Args, depth);
            }
            return;
        }
        // not expanded: no sites inside; a macro that may declare names in statement/item position
        if inv.position != Position::Expr && !(def.is_none() && std_without_items(&inv.name)) {
            self.failed = true;
        }
    }
}

/// Substitutes the bindings of the selected rule in transcriber elements (`iteration`: inside a repetition).
#[allow(clippy::too_many_arguments)]
fn substitute(
    elements: &[Value],
    binds: &[MacroBind],
    iteration: Option<usize>,
    repeating: &std::collections::HashSet<String>,
    text: &OText,
    ranges: &[(usize, usize)],
    same_file: bool,
    out: &mut OText,
) -> Result<(), ()> {
    for e in elements {
        if let Some(t) = e["t"].as_str() {
            out.push(t, Origin::Transcriber);
        } else if let Some(var) = e["v"].as_str() {
            if var == "$crate" {
                if !same_file {
                    return Err(());
                }
                out.push("crate", Origin::Transcriber);
                continue;
            }
            let all: Vec<&MacroBind> = binds.iter().filter(|b| b.0 == var).collect();
            let bind = if repeating.contains(var) { iteration.and_then(|j| all.get(j).copied()) } else { all.first().copied().filter(|_| all.len() == 1) };
            let Some((_, frag, s, e)) = bind else { return Err(()) };
            if s >= e || *e > ranges.len() {
                return Err(());
            }
            let (from, to) = (ranges[*s].0, ranges[*e - 1].1);
            if frag.as_str() == "expr" {
                out.push("(", Origin::Transcriber);
                out.push_slice(text, from, to);
                out.push(")", Origin::Transcriber);
            } else {
                out.push_slice(text, from, to);
            }
        } else if let Some(inner) = e["r"].as_array() {
            let mut vars = Vec::new();
            collect_vars(inner, &mut vars);
            let counts: Vec<usize> = vars.iter().filter(|v| repeating.contains(*v)).map(|v| binds.iter().filter(|b| &b.0 == v).count()).collect();
            let Some(&n) = counts.first() else { return Err(()) };
            if counts.iter().any(|&c| c != n) || iteration.is_some() {
                return Err(());
            }
            for j in 0..n {
                if j > 0 {
                    if let Some(sep) = e["s"].as_str() {
                        out.push(sep, Origin::Transcriber);
                    }
                }
                substitute(inner, binds, Some(j), repeating, text, ranges, same_file, out)?;
            }
        } else {
            return Err(());
        }
    }
    Ok(())
}

fn collect_vars(elements: &[Value], out: &mut Vec<String>) {
    for e in elements {
        if let Some(v) = e["v"].as_str() {
            out.push(v.to_owned());
        } else if let Some(inner) = e["r"].as_array() {
            collect_vars(inner, out);
        }
    }
}

/// the proven call sites of an item-level invocation `inv` of `file` (callee, line, whether
/// the callee comes from the invocation's tokens, depth), none when the expansion is not proven.
fn expansion_sites(resolver: &PathResolver, defs: &[MacroDef], file: &str, root: &str, inv: &Value) -> Vec<(String, i64, bool, usize)> {
    let (Some(name), Some(line)) = (inv["name"].as_str(), inv["line"].as_i64()) else { return Vec::new() };
    let scope = inv["scope"].as_str().unwrap_or("");
    let Some(def) = resolver.item_macro_def(defs, file, root, scope, name, line) else { return Vec::new() };
    let shape = &inv["shape"];
    let (Some(toks), Some(ext)) = (shape["toks"].as_array(), shape["ext"].as_array()) else { return Vec::new() };
    let lines: Vec<i64> = shape["lines"].as_array().map(|l| l.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
    // the invocation's tokens, joined by spaces (a long literal is an empty string literal)
    let mut text = OText::default();
    let mut ranges = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        let start = text.s.len();
        text.push(t[1].as_str().unwrap_or("\"\""), Origin::Arg(i, 0));
        ranges.push((start, text.s.len()));
        text.push(" ", Origin::Other);
    }
    let mut x = Expander {
        resolver,
        defs,
        file,
        root,
        scope,
        line,
        expansions: 0,
        failed: false,
        blocked: false,
        bound: std::collections::HashSet::new(),
        sites: Vec::new(),
    };
    if let Expanded::Opaque = x.expand(def, &text, &ranges, toks, ext, codegraph_rust::expand::Position::Item, 1) {
        return Vec::new();
    }
    if x.failed || x.blocked {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (callee, origin, depth) in x.sites {
        let first = callee.split("::").next().unwrap_or("");
        if first.is_empty() || x.bound.contains(first) {
            continue;
        }
        let (at, argument) = match origin {
            Origin::Transcriber => (line, false),
            Origin::Arg(t, off) => {
                let Some(text) = toks.get(t).and_then(|t| t[1].as_str()) else { continue };
                let Some(&l) = lines.get(t) else { continue };
                (l + text.get(..off).map_or(0, |p| p.matches('\n').count()) as i64, true)
            }
            Origin::Other => continue,
        };
        if !out.iter().any(|(c, l, a, _)| *c == callee && *l == at && *a == argument) {
            out.push((callee, at, argument, depth));
        }
    }
    out
}

/// functions that are build alternatives of one another (each under its own `cfg` predicates).
fn cfg_alternatives(graph: &CodeGraph, targets: &[NodeId]) -> bool {
    let mut defs = Vec::new();
    for id in targets {
        let Ok(n) = graph.get_node(*id) else { return false };
        if n.node_type != NodeType::Function {
            return false;
        }
        let (Some(path), Some(line)) = (n.properties.get_string("path"), n.properties.get_int("line_start")) else { return false };
        defs.push((path.to_owned(), line as usize, crate::watcher::type_flow::arity_of(n)));
    }
    crate::watcher::type_flow::rust_cfg_alternatives(&defs)
}

/// resolves the Rust call sites left by the lexical mapper and the
/// scoped `use` bindings (module paths, re-exports, visible globs, fn-body scopes) and records
/// the `use` bindings of functions reached only through them as Imports edges.
pub(super) fn resolve_module_paths(graph: &mut CodeGraph) {
    // Recompute from scratch: drop this resolver's edges and restore the sites it resolved.
    let stale: Vec<_> = graph.iter_edges()
        .filter(|(_, e)| {
            (e.edge_type == EdgeType::Calls
                && matches!(e.properties.get_string("resolver"), Some(MODULE_PATH_RESOLVER | RECEIVER_TYPE_RESOLVER | ASSOC_PATH_RESOLVER | ITEM_MACRO_RESOLVER | MACRO_EXPAND_RESOLVER)))
                || (e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(MACRO_REFERENCE_RESOLVER))
        })
        .map(|(id, _)| id).collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let restored: Vec<_> = graph.iter_nodes().filter_map(|(id, node)| {
        let previous: Vec<Value> = serde_json::from_str(node.properties.get_string(RESOLVED_SITES)?).ok()?;
        if previous.is_empty() {
            return None;
        }
        let mut sites: Vec<Value> = node.properties.get_string("unresolved_call_sites")
            .and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        for site in previous {
            if !sites.iter().any(|s| s["callSiteId"] == site["callSiteId"]) {
                sites.push(site);
            }
        }
        Some((id, sites))
    }).collect();
    for (id, sites) in restored {
        let mut names: Vec<String> = sites.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
        names.sort();
        names.dedup();
        let _ = graph.update_node_properties(id, PropertyMap::new()
            .with("unresolved_count", sites.len() as i64)
            .with("unresolved_calls", names)
            .with("unresolved_call_sites", serde_json::to_string(&sites).unwrap())
            .with(RESOLVED_SITES, "[]"));
    }

    let mut resolver = PathResolver::new(graph);
    resolver.attribute_ambiguous_methods(graph);
    let mut edges = Vec::new();
    let mut updates = Vec::new();
    // References from a file to the macros its item-level invocations use, and the sites of
    // those invocations whose fragment is provably an evaluated expression
    let defs = macro_defs(graph);
    let mut references: Vec<(NodeId, NodeId)> = Vec::new();
    for (file_id, node) in graph.iter_nodes() {
        if node.node_type != NodeType::CodeFile || node.properties.get_string("language") != Some("rust") {
            continue;
        }
        let Some(path) = node.properties.get_string("path") else { continue };
        let root = node.properties.get_string("rust_crate_root").unwrap_or("");
        let invocations: Vec<Value> = node.properties.get_string("rust_item_macros").and_then(|r| serde_json::from_str(r).ok()).unwrap_or_default();
        for inv in &invocations {
            let (Some(name), Some(line)) = (inv["name"].as_str(), inv["line"].as_i64()) else { continue };
            if let Some(def) = resolver.item_macro_def(&defs, path, root, inv["scope"].as_str().unwrap_or(""), name, line) {
                if !references.contains(&(file_id, def.id)) {
                    references.push((file_id, def.id));
                }
            }
        }
        let sites: Vec<Value> = node.properties.get_string("unresolved_call_sites").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        // also a file whose invocations have no site of their own
        if !sites.iter().any(|s| s.get("itemMacro").is_some()) && invocations.is_empty() {
            continue;
        }
        let mut remaining = Vec::new();
        let mut resolved = Vec::new();
        for mut site in sites {
            let Some(info) = site.get("itemMacro").cloned() else {
                remaining.push(site);
                continue;
            };
            let callee = site["callee"].as_str().unwrap_or("").to_owned();
            let first = callee.split("::").next().unwrap_or("").to_owned();
            let scope = info["scope"].as_str().unwrap_or("");
            let line = site["line"].as_i64().unwrap_or(0);
            let invocation_line = invocations
                .iter()
                .filter(|i| i["name"] == info["macro"] && i["scope"] == info["scope"] && i["line"].as_i64().is_some_and(|l| l <= line))
                .filter_map(|i| i["line"].as_i64())
                .max()
                .unwrap_or(line);
            let def = info["macro"].as_str().and_then(|m| resolver.item_macro_def(&defs, path, root, scope, m, invocation_line));
            let provable = def.is_some_and(|d| match d.rules.as_slice() {
                [rule] => {
                    let arg = info["arg"].as_u64();
                    rule["arity"].as_u64().is_some_and(|a| Some(a) == info["args"].as_u64())
                        && arg.is_some_and(|a| rule["exprArgs"].as_array().is_some_and(|x| x.iter().any(|v| v.as_u64() == Some(a))))
                        && rule["blocked"].as_bool() == Some(false)
                        && !statement_macro_blocks(rule)
                        && !rule["declared"].as_array().is_some_and(|x| x.iter().any(|v| v.as_str() == Some(first.as_str())))
                        && !info["idents"].as_array().is_some_and(|x| x.iter().any(|v| v.as_str() == Some(first.as_str())))
                        && info["nested"].as_bool() == Some(false)
                        && info["bound"].as_bool() == Some(false)
                }
                _ => false,
            });
            // else the rule rustc selects by matcher
            let provable = provable
                || def.is_some_and(|d| {
                    info["inv"].as_u64().and_then(|k| invocations.get(k as usize)).is_some_and(|inv| rule_proves_site(d, &inv["shape"], &info, &first))
                });
            let mut target = None;
            if provable && !callee.contains('.') && line > 0 {
                if let Some(ctx) = resolver.ctx_at(path, scope) {
                    if let [t] = resolver.call_targets(&ctx, &callee)[..] {
                        target = Some(t);
                    }
                }
            }
            match target {
                Some(t) => {
                    let props = PropertyMap::new()
                        .with("resolver_evidence_version", 1i64)
                        .with("resolution_status", "resolved_static")
                        .with("resolver", ITEM_MACRO_RESOLVER)
                        .with("resolved_by", ITEM_MACRO_RESOLVER)
                        .with("binding", callee.clone())
                        .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned())
                        .with("call_site_line", line)
                        .with("is_direct", "true");
                    edges.push((file_id, t, props));
                    resolved.push(site);
                }
                None => {
                    site["macroResolution"] = Value::from("macro_rules_unproven");
                    remaining.push(site);
                }
            }
        }
        // the sites of the declarative expansion of each invocation
        let mut seen: std::collections::HashSet<(String, i64, bool, NodeId)> = std::collections::HashSet::new();
        for (k, inv) in invocations.iter().enumerate() {
            let found = expansion_sites(&resolver, &defs, path, root, inv);
            if found.is_empty() {
                continue;
            }
            let Some(ctx) = resolver.ctx_at(path, inv["scope"].as_str().unwrap_or("")) else { continue };
            for (callee, line, argument, depth) in found {
                let same = |s: &Value| {
                    s["itemMacro"]["inv"].as_u64() == Some(k as u64)
                        && s["callee"].as_str().is_some_and(|c| c.chars().filter(|c| !c.is_whitespace()).collect::<String>() == callee)
                        && s["line"].as_i64() == Some(line)
                };
                // a site already proved keeps its edge
                if argument && resolved.iter().any(same) {
                    continue;
                }
                let [target] = resolver.call_targets(&ctx, &callee)[..] else { continue };
                if !seen.insert((callee.clone(), line, argument, target)) {
                    continue;
                }
                let mut id = format!("{path}:{line}:macro:{k}:{callee}");
                if argument {
                    if let Some(pos) = remaining.iter().position(same) {
                        let site = remaining.remove(pos);
                        id = site["callSiteId"].as_str().unwrap_or(&id).to_owned();
                        resolved.push(site);
                    }
                }
                let props = PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", MACRO_EXPAND_RESOLVER)
                    .with("resolved_by", MACRO_EXPAND_RESOLVER)
                    .with("binding", callee.clone())
                    .with("call_site_id", id)
                    .with("call_site_line", line)
                    .with("is_direct", "true")
                    .with("macro_name", inv["name"].as_str().unwrap_or("").to_owned())
                    .with("macro_site_origin", if argument { "argument" } else { "transcriber" })
                    .with("macro_expansion_depth", depth as i64);
                edges.push((file_id, target, props));
            }
        }
        let mut names: Vec<String> = remaining.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
        names.sort();
        names.dedup();
        updates.push((file_id, PropertyMap::new()
            .with("unresolved_count", remaining.len() as i64)
            .with("unresolved_calls", names)
            .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap())
            .with(RESOLVED_SITES, serde_json::to_string(&resolved).unwrap())));
    }
    for (file_id, def) in references {
        let _ = graph.add_edge(file_id, def, EdgeType::References, PropertyMap::new()
            .with("resolver", MACRO_REFERENCE_RESOLVER)
            .with("resolved_by", MACRO_REFERENCE_RESOLVER)
            .with("resolver_evidence_version", 1i64));
    }
    for (caller, node) in graph.iter_nodes() {
        if node.node_type != NodeType::Function || node.properties.get_string("language") != Some("rust") {
            continue;
        }
        let Some(sites) = node.properties.get_string("unresolved_call_sites")
            .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok()) else { continue };
        let (Some(path), Some(name)) = (node.properties.get_string("path"), node.properties.get_string("name")) else { continue };
        let Some(ctx) = resolver.ctx(path, node.properties.get_string("lexical_scope").unwrap_or(""), name) else { continue };
        let owner = node.properties.get_string("owner").unwrap_or("");
        let mut remaining = Vec::new();
        let mut resolved = Vec::new();
        for site in sites {
            let callee = site["callee"].as_str().unwrap_or("");
            let eligible = matches!(site["reason"].as_str(), Some("unresolved_namespace" | "missing_or_ambiguous_binding"))
                && site["isDirect"].as_bool() != Some(false)
                && !callee.contains('.')
                && site["candidateTargets"].as_array().is_none_or(Vec::is_empty)
                && site["line"].as_i64().is_some_and(|l| l > 0);
            // the file itself declares the function once per build configuration
            let alternatives = !eligible && site["reason"].as_str() == Some("missing_or_ambiguous_binding") && site["isDirect"].as_bool() != Some(false)
                && !callee.contains(['.', ':']) && site["line"].as_i64().is_some_and(|l| l > 0) && {
                    let found = resolver.call_targets(&ctx, callee);
                    found.len() >= 2 && cfg_alternatives(graph, &found)
                };
            let eligible = eligible || alternatives;
            let mut targets = if eligible { resolver.call_targets(&ctx, callee) } else { Vec::new() };
            let mut by = MODULE_PATH_RESOLVER;
            // `T::f(…)` / `crate::m::T::f(…)` with `T` a struct/enum/union the path denotes
            // (imported, qualified or local): the unique inherent associated fn `f` of `T`; a trait method of that name
            // or a type name that is not unique keeps the site open
            // an eligible site of an evaluating std macro follows the same rules
            if eligible && targets.is_empty() {
                if let Some((ty_path, assoc)) = callee.rsplit_once("::") {
                    let method = resolver
                        .struct_type(&ctx, ty_path, owner, graph)
                        // the only inherent fn, else the fn of the only `impl Trait for T` defining it
                        .and_then(|t| resolver.method_of(&[t], assoc, graph).map(|m| m.0));
                    if let Some(method) = method {
                        targets = vec![method];
                        by = ASSOC_PATH_RESOLVER;
                    }
                }
            }
            // `S(…)` / `E::V(…)` construct a repository type: an edge to the type
            if eligible && targets.is_empty() {
                if let Some(t) = resolver.constructor_target(&ctx, callee, owner, graph) {
                    targets = vec![t];
                    by = CONSTRUCTOR_RESOLVER;
                }
            }
            // `x.m(…)` on a receiver built by `T::new(…)` and methods returning the type itself; a site
            // read in a macro token tree is never resolved
            if !eligible
                && (site["reason"].as_str() == Some("unknown_receiver")
                    // `T::default().m()` is left `unresolved_namespace` by the lexical pass
                    || (site["reason"].as_str() == Some("unresolved_namespace") && callee.contains('.')))
                && site["isDirect"].as_bool() != Some(false)
                // the parser writes a chain only for the arguments of an evaluating std macro
                && (site["inMacro"].as_bool() != Some(true) || site.get("rustReceiver").is_some())
                && site["line"].as_i64().is_some_and(|l| l > 0)
            {
                if let Some(target) = site.get("rustReceiver").and_then(|chain| resolver.chain_target(&ctx, chain, owner, graph)) {
                    targets = vec![target];
                    by = RECEIVER_TYPE_RESOLVER;
                }
            }
            if targets.len() == 1 {
                let props = PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", by)
                    .with("resolved_by", by)
                    .with("binding", callee)
                    .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned())
                    .with("call_site_line", site["line"].as_i64().unwrap_or(0))
                    .with("is_direct", "true");
                let props = if by == CONSTRUCTOR_RESOLVER { props.with("call_kind", "construct") } else { props };
                edges.push((caller, targets[0], props));
                resolved.push(site);
            } else if eligible && by == MODULE_PATH_RESOLVER && targets.len() >= 2 && cfg_alternatives(graph, &targets) {
                // one definition per build configuration (`#[cfg(unix)] pub use imp::f;` and
                // `#[cfg(not(unix))] pub fn f`): an edge to each, marked as alternatives
                for target in &targets {
                    let props = PropertyMap::new()
                        .with("resolver_evidence_version", 1i64)
                        .with("resolution_status", "resolved_static")
                        .with("resolver", by)
                        .with("resolved_by", by)
                        .with("binding", callee)
                        .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned())
                        .with("call_site_line", site["line"].as_i64().unwrap_or(0))
                        .with("is_direct", "true");
                    edges.push((caller, *target, crate::watcher::type_flow::alternative_props(props, "cfg_alternative", targets.len())));
                }
                resolved.push(site);
            } else {
                remaining.push(site);
            }
        }
        if !resolved.is_empty() {
            let mut names: Vec<String> = remaining.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
            names.sort();
            names.dedup();
            updates.push((caller, PropertyMap::new()
                .with("unresolved_count", remaining.len() as i64)
                .with("unresolved_calls", names)
                .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap())
                .with(RESOLVED_SITES, serde_json::to_string(&resolved).unwrap())));
        }
    }
    for (from, to, props) in edges {
        let _ = graph.add_edge(from, to, EdgeType::Calls, props);
    }
    for (id, props) in updates {
        let _ = graph.update_node_properties(id, props);
    }

    // `use` bindings of functions the crate-path pass could not resolve (super/self/relative
    // paths, re-exports, globs are excluded: they bind no single name).
    let imports: Vec<_> = graph.iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Imports)
        .filter_map(|(_, e)| {
            let file = graph.get_node(e.source_id).ok()?;
            let path = file.properties.get_string("path")?.to_owned();
            let raw = graph.get_node(e.target_id).ok()?.properties.get_string("import_bindings")?;
            Some((e.source_id, e.target_id, path, serde_json::from_str::<Vec<Value>>(raw).ok()?,
                  e.properties.get_string("use_scope").map(str::to_owned)))
        })
        .collect();
    for (file_id, module_id, path, mut bindings, use_scope) in imports {
        let Some(ctx) = resolver.ctx(&path, use_scope.as_deref().unwrap_or(""), "") else { continue };
        let mut changed = false;
        for binding in &mut bindings {
            if binding["resolutionStatus"].as_str() == Some("resolved_static") {
                continue;
            }
            let Some(namespace) = binding["namespace"].as_str() else { continue };
            let namespace: String = namespace.chars().filter(|c| !c.is_whitespace()).collect();
            if namespace.ends_with('*') {
                continue;
            }
            let targets = resolver.use_target(&ctx.module, &namespace, Ns::Value, 0).1;
            let [target] = targets[..] else { continue };
            let Ok(node) = graph.get_node(target) else { continue };
            let (Some(name), Some(target_path)) = (node.properties.get_string("name").map(str::to_owned),
                                                    node.properties.get_string("path").map(str::to_owned)) else { continue };
            let alias = binding["alias"].as_str().map(str::to_owned).unwrap_or_else(|| namespace.rsplit("::").next().unwrap_or("").to_owned());
            let exists = graph.get_edges_between(file_id, target).unwrap_or_default().iter().any(|id| {
                graph.get_edge(*id).is_ok_and(|e| e.edge_type == EdgeType::Imports
                    && e.properties.get_string("alias") == Some(alias.as_str())
                    && e.properties.get_string("use_scope") == use_scope.as_deref())
            });
            if !exists {
                let mut props = PropertyMap::new();
                if let Some(scope) = &use_scope {
                    props = props.with("use_scope", scope.clone());
                }
                let _ = graph.add_edge(file_id, target, EdgeType::Imports, props
                    .with("imported_symbol", name)
                    .with("alias", alias)
                    .with("resolved_path", target_path.clone())
                    .with("resolver_evidence_version", 1i64)
                    .with("resolved_by", MODULE_PATH_RESOLVER));
            }
            binding["classification"] = Value::from("internal");
            binding["resolvedPath"] = Value::from(target_path);
            binding["resolutionStatus"] = Value::from("resolved_static");
            changed = true;
        }
        if changed {
            let _ = graph.update_node_properties(module_id, PropertyMap::new()
                .with("import_bindings", serde_json::to_string(&bindings).unwrap()));
        }
    }
}

/// the module tree, the `use` bindings and the
/// macros of the repository, for the common type-flow pass.
pub(crate) struct RustPaths {
    resolver: PathResolver,
    defs: Vec<MacroDef>,
    known: std::cell::RefCell<HashMap<(String, String, String, u8), Vec<NodeId>>>,
}

impl RustPaths {
    pub(crate) fn new(graph: &CodeGraph) -> Self {
        Self { resolver: PathResolver::new(graph), defs: macro_defs(graph), known: Default::default() }
    }

    fn named(&self, file: &str, scope: &str, path: &str, ns: Ns) -> Vec<NodeId> {
        let key = (file.to_owned(), scope.to_owned(), path.to_owned(), ns as u8);
        if let Some(found) = self.known.borrow().get(&key) {
            return found.clone();
        }
        let found = self.resolver.ctx_at(file, scope).map(|ctx| self.resolver.targets(&ctx, path, ns)).unwrap_or_default();
        self.known.borrow_mut().insert(key, found.clone());
        found
    }

    /// The types a name or a path written in the scope `scope` (modules and functions of the file) denotes.
    pub(crate) fn types(&self, file: &str, scope: &str, path: &str) -> Vec<NodeId> {
        self.named(file, scope, path, Ns::Type)
    }

    pub(crate) fn aliases(&self, file: &str, scope: &str, path: &str) -> Vec<NodeId> {
        self.named(file, scope, path, Ns::Alias)
    }

    pub(crate) fn functions(&self, file: &str, scope: &str, path: &str) -> Vec<NodeId> {
        self.named(file, scope, path, Ns::Value)
    }

    /// the token ranges of an invocation `name!(…)` in a function that the macro of the repository it
    /// names writes as expressions of the caller; None when the macro, its rule or what it does with them is not known.
    pub(crate) fn macro_arguments(&self, file: &str, scope: &str, name: &str, line: usize, shape: &Value) -> Option<Vec<(usize, usize)>> {
        let def = self.macro_of(file, scope, name, line as i64)?;
        let (toks, ext) = (shape["toks"].as_array()?, shape["ext"].as_array()?);
        let mut selected = None;
        for rule in &def.rules {
            match (MacroMatch { toks, ext, steps: 0 }).rule(rule["matcher"].as_array()?) {
                RuleMatch::None => continue,
                RuleMatch::Undecidable => return None,
                RuleMatch::One(binds) => {
                    selected = Some((rule, binds));
                    break;
                }
            }
        }
        let (rule, binds) = selected?;
        // (an item the macro declares may take the place of a function the argument names)
        let evaluates = |n: &str| std_without_items(n) || crate::watcher::type_flow::RUST_EVALUATING_MACROS.contains(&n);
        if rule["blocked"].as_bool() != Some(false) || rule["declared"].as_array().is_none_or(|d| !d.is_empty())
            || rule["stmtMacros"].as_array().is_none_or(|all| !all.iter().all(|n| n.as_str().is_some_and(evaluates))) {
            return None;
        }
        let evaluated = evaluated_variables(rule["transcriber"].as_array()?);
        // `($($arg:tt)*)` handed over as it is to a macro that evaluates its arguments
        if !toks.is_empty() && binds.len() == toks.len() && binds.iter().all(|(v, frag, ..)| frag == "tt" && *v == binds[0].0) {
            return evaluated.contains(&binds[0].0).then(|| vec![(0, toks.len())]);
        }
        let mut out: Vec<(usize, usize)> = binds.into_iter()
            .filter(|(var, frag, from, to)| matches!(frag.as_str(), "expr" | "block") && from < to && evaluated.contains(var))
            .map(|(_, _, from, to)| (from, to)).collect();
        out.sort_unstable();
        out.dedup();
        (!out.is_empty()).then_some(out)
    }

    /// The `macro_rules!` a macro name (or path) written in a function of `file` stands for: the one in scope in the file, the one
    /// a `use` brings in, else the only one of the crate (it is in textual scope, or the program is not one).
    fn macro_of(&self, file: &str, scope: &str, written: &str, line: i64) -> Option<&MacroDef> {
        let (head, name) = match written.rsplit_once("::") {
            Some((path, name)) => (Some(path.split("::").next().unwrap_or("")), name),
            None => (None, written),
        };
        let root = self.resolver.roots.get(file).filter(|r| !r.is_empty())?;
        if head.is_none() {
            if let Some(def) = self.resolver.item_macro_def(&self.defs, file, root, scope, name, line) {
                return Some(def);
            }
            // (a `println!` of the crate: the standard one, if it is not in scope, evaluates the arguments too)
            if STD_MACROS.contains(&name) && !crate::watcher::type_flow::RUST_EVALUATING_MACROS.contains(&name) {
                return None;
            }
        }
        let mut heads: Vec<String> = head.map(|h| vec![h.to_owned()]).unwrap_or_else(|| {
            self.resolver.uses.iter().filter(|((f, _), _)| f == file).flat_map(|(_, all)| all.iter())
                .filter(|b| !b.glob && b.name == name).map(|b| b.namespace.split("::").next().unwrap_or("").to_owned()).collect()
        });
        heads.sort();
        heads.dedup();
        let home = match &heads[..] {
            [] => root.clone(),
            [one] if matches!(one.as_str(), "crate" | "self" | "super") => root.clone(),
            [one] => {
                let entries = self.resolver.extern_crate(file, one);
                let [entry] = &entries[..] else { return None };
                self.resolver.roots.get(&entry.file)?.clone()
            }
            _ => return None,
        };
        let all: Vec<&MacroDef> = self.defs.iter().filter(|d| d.name == name && d.root == home && (home == *root || d.exported)).collect();
        // (one written after the call in the same file is not in scope there unless it is exported)
        let [one] = all[..] else { return None };
        (one.path != file || one.line < line || one.exported).then_some(one)
    }
}

/// the metavariables a transcriber writes outside macros that may not evaluate them (`stringify!($e)`).
fn evaluated_variables(transcriber: &[Value]) -> std::collections::HashSet<String> {
    fn read(elements: &[Value], text: &mut String, groups: &mut Vec<bool>, out: &mut std::collections::HashSet<String>) {
        for e in elements {
            if let Some(t) = e["t"].as_str() {
                let bytes = t.as_bytes();
                let mut i = 0;
                while i < bytes.len() {
                    match bytes[i] {
                        b'"' => {
                            i += 1;
                            while i < bytes.len() && bytes[i] != b'"' {
                                i += if bytes[i] == b'\\' { 2 } else { 1 };
                            }
                            text.push('"');
                        }
                        b'/' if bytes.get(i + 1) == Some(&b'/') => {
                            while i < bytes.len() && bytes[i] != b'\n' {
                                i += 1;
                            }
                        }
                        c @ (b'(' | b'[' | b'{') => {
                            // `name!(`: only the macros that evaluate their arguments
                            let evaluates = match text.trim_end().strip_suffix('!') {
                                Some(before) => {
                                    let name: String = before.trim_end().chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect();
                                    name.is_empty() || matches!(name.as_str(), "return" | "in" | "if" | "while" | "match")
                                        || crate::watcher::type_flow::RUST_EVALUATING_MACROS.contains(&name.as_str())
                                }
                                None => true,
                            };
                            groups.push(evaluates);
                            text.push(c as char);
                        }
                        c @ (b')' | b']' | b'}') => {
                            groups.pop();
                            text.push(c as char);
                        }
                        c => text.push(c as char),
                    }
                    i += 1;
                }
            } else if let Some(v) = e["v"].as_str() {
                if groups.iter().all(|g| *g) {
                    out.insert(v.to_owned());
                }
                text.push('x');
            } else if let Some(inner) = e["r"].as_array() {
                read(inner, text, groups, out);
            }
        }
    }
    let mut out = Default::default();
    read(transcriber, &mut String::new(), &mut Vec::new(), &mut out);
    out
}

/// `impl Trait for T` with the trait in another file or crate: the trait path
/// written at the impl is looked up as a type path from the impl's scope (module tree, `use` bindings, globs, path
/// dependencies of the package) and only a unique trait (Interface node) gives an Implements edge. Recomputed on
/// every pass, idempotent; never added when the edge already exists.
pub(super) fn resolve_trait_impls(graph: &mut CodeGraph) {
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Implements && e.properties.get_string("resolver") == Some(TRAIT_IMPL_RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let pending: Vec<(NodeId, String, Vec<Value>)> = graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::Class && n.properties.get_string("language") == Some("rust"))
        .filter_map(|(id, n)| {
            let raw = n.properties.get_string("rust_trait_impls")?;
            Some((id, n.properties.get_string("path")?.to_owned(), serde_json::from_str(raw).ok()?))
        })
        .collect();
    if pending.is_empty() {
        return;
    }
    let mut resolver = PathResolver::new(graph);
    resolver.attribute_ambiguous_methods(graph);
    let mut edges = Vec::new();
    for (implementor, path, references) in pending {
        for reference in references {
            let (Some(trait_path), Some(scope)) = (reference["trait"].as_str(), reference["scope"].as_str()) else { continue };
            let Some(ctx) = resolver.ctx_at(&path, scope) else { continue };
            let found = resolver.targets(&ctx, trait_path, Ns::Type);
            let [target] = found[..] else { continue };
            if graph.get_node(target).is_ok_and(|n| n.node_type == NodeType::Interface) && !edges.contains(&(implementor, target)) {
                edges.push((implementor, target));
            }
        }
    }
    for (from, to) in edges {
        let exists = graph.get_edges_between(from, to).unwrap_or_default().iter()
            .any(|id| graph.get_edge(*id).is_ok_and(|e| e.edge_type == EdgeType::Implements));
        if !exists {
            let _ = graph.add_edge(from, to, EdgeType::Implements, PropertyMap::new()
                .with("resolver", TRAIT_IMPL_RESOLVER)
                .with("resolved_by", TRAIT_IMPL_RESOLVER)
                .with("resolver_evidence_version", 1i64));
        }
    }
}

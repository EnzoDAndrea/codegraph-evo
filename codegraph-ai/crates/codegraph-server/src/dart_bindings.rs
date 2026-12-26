// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Dart cross-file
//! evidence. `package:` URIs map to the `lib/` directory of the unique package of that
//! name (`pubspec.yaml`), relative URIs to the file they name; libraries are files with
//! their parts. Sites left unresolved in their file resolve, in Dart's lexical order, to
//! the unique declaration of the library's other files, else of the namespaces
//! exported by the imported libraries (show/hide), or of the imports with a prefix.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Names a scope binds: declarations of the graph, and names that are not graph nodes
/// (variables, type aliases) or come from libraries outside the repository.
#[derive(Default, Clone)]
struct Namespace {
    nodes: HashMap<String, HashSet<NodeId>>,
    opaque: HashSet<String>,
}

impl Namespace {
    fn merge(&mut self, other: &Namespace, visible: impl Fn(&str) -> bool) -> bool {
        let mut changed = false;
        for (name, nodes) in &other.nodes {
            if visible(name) {
                let entry = self.nodes.entry(name.clone()).or_default();
                for node in nodes {
                    changed |= entry.insert(*node);
                }
            }
        }
        for name in &other.opaque {
            if visible(name) {
                changed |= self.opaque.insert(name.clone());
            }
        }
        changed
    }

    fn has(&self, name: &str) -> bool {
        self.nodes.contains_key(name) || self.opaque.contains(name)
    }

    /// The single declaration a name stands for; None if unknown, opaque or ambiguous.
    fn unique(&self, name: &str) -> Option<NodeId> {
        if self.opaque.contains(name) {
            return None;
        }
        match self.nodes.get(name).map(|n| n.iter().copied().collect::<Vec<_>>()).as_deref() {
            Some([one]) => Some(*one),
            _ => None,
        }
    }
}

struct Directive {
    kind: String,
    target: Option<NodeId>,
    prefix: Option<String>,
    show: Vec<String>,
    hide: Vec<String>,
    conditional: bool,
}

impl Directive {
    fn visible(&self, name: &str) -> bool {
        (self.show.is_empty() || self.show.iter().any(|s| s == name)) && !self.hide.iter().any(|h| h == name)
    }
}

fn parent_dir(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

/// `dir/uri` with `.`/`..` segments removed; None when `..` leaves the root.
fn join(dir: &str, uri: &str) -> Option<String> {
    let absolute = dir.starts_with('/');
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for segment in uri.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    Some(if absolute { format!("/{joined}") } else { joined })
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let files: HashMap<String, NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::CodeFile && n.properties.get_string("language") == Some("dart"))
        .filter_map(|(id, n)| n.properties.get_string("path").map(|p| (p.to_owned(), id)))
        .collect();
    if files.is_empty() {
        return;
    }
    let path_of: HashMap<NodeId, String> = files.iter().map(|(p, id)| (*id, p.clone())).collect();

    // Packages: top-level `name` of each pubspec.yaml; a name with several roots is ambiguous.
    let mut roots: HashMap<String, Vec<String>> = HashMap::new();
    for (_, node) in graph.iter_nodes() {
        let props = &node.properties;
        let Some(path) = props.get_string("path") else { continue };
        if node.node_type == NodeType::CodeFile
            || !(path == "pubspec.yaml" || path.ends_with("/pubspec.yaml"))
            || props.get_string("name") != Some("name")
            || props.get_int("yaml_document") != Some(0)
            || props.get_string("value_kind") != Some("scalar")
        {
            continue;
        }
        let value = props.get_string("body_prefix").unwrap_or("").trim().trim_matches(['\'', '"']).to_owned();
        if !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            roots.entry(value).or_default().push(parent_dir(path).to_owned());
        }
    }
    let resolve_uri = |from: &str, uri: &str| -> Option<NodeId> {
        let path = if let Some(rest) = uri.strip_prefix("package:") {
            let (package, relative) = rest.split_once('/')?;
            let root = match roots.get(package).map(Vec::as_slice) {
                Some([root]) => root,
                _ => return None,
            };
            join(&join(root, "lib")?, relative)?
        } else if uri.contains(':') {
            return None;
        } else {
            join(parent_dir(from), uri)?
        };
        files.get(&path).copied()
    };

    // Directives, resolved to files; file → file Imports edges.
    let mut directives: HashMap<NodeId, Vec<Directive>> = HashMap::new();
    let mut new_imports = Vec::new();
    for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Imports) {
        let Some(from) = path_of.get(&edge.source_id) else { continue };
        let Ok(module) = graph.get_node(edge.target_id) else { continue };
        if module.node_type != NodeType::Module {
            continue;
        }
        let Some(kind) = edge.properties.get_string("dart_directive") else { continue };
        let uri = module.properties.get_string("name").unwrap_or("");
        let target = resolve_uri(from, uri);
        let directive = Directive {
            kind: kind.to_owned(),
            target,
            prefix: edge.properties.get_string("alias").map(str::to_owned),
            show: edge.properties.get_string_list_compat("dart_show").unwrap_or_default(),
            hide: edge.properties.get_string_list_compat("dart_hide").unwrap_or_default(),
            conditional: edge.properties.get_bool("dart_conditional") == Some(true),
        };
        if let Some(target) = target {
            let props = edge
                .properties
                .clone()
                .with("resolved_path", path_of[&target].clone())
                .with("resolver_evidence_version", 1i64)
                .with("resolved_by", "dart_uri_v1");
            new_imports.push((edge.source_id, target, props));
        }
        directives.entry(edge.source_id).or_default().push(directive);
    }
    for (source, target, props) in new_imports {
        let line = props.get_int("import_line");
        let exists = graph.get_edges_between(source, target).unwrap_or_default().iter().any(|id| {
            graph.get_edge(*id).is_ok_and(|e| e.edge_type == EdgeType::Imports && e.properties.get_int("import_line") == line)
        });
        if !exists {
            let _ = graph.add_edge(source, target, EdgeType::Imports, props);
        }
    }

    // Libraries: a part belongs to the unique file that lists it (parts may nest).
    let mut owners: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    for (file, list) in &directives {
        for d in list.iter().filter(|d| d.kind == "part") {
            if let Some(part) = d.target.filter(|p| p != file) {
                owners.entry(part).or_default().push(*file);
            }
        }
    }
    let parent_of = |file: NodeId| owners.get(&file).filter(|o| o.len() == 1).map(|o| o[0]);
    // The file and its enclosing parts up to the library (cycle-safe).
    let ancestry = |file: NodeId| -> Vec<NodeId> {
        let mut chain = vec![file];
        while let Some(parent) = parent_of(*chain.last().unwrap()) {
            if chain.contains(&parent) {
                break;
            }
            chain.push(parent);
        }
        chain
    };
    let mut library_files: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    for file in files.values() {
        library_files.entry(*ancestry(*file).last().unwrap()).or_default().push(*file);
    }
    let library_of: HashMap<NodeId, NodeId> =
        library_files.iter().flat_map(|(lib, members)| members.iter().map(move |m| (*m, *lib))).collect();

    // Top-level declarations per file, members per type.
    let mut declared: HashMap<NodeId, Namespace> = HashMap::new();
    let mut members: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Contains) {
        let (Ok(parent), Ok(child)) = (graph.get_node(edge.source_id), graph.get_node(edge.target_id)) else { continue };
        if child.properties.get_string("language") != Some("dart") || child.properties.get_string("dart_kind").is_none() {
            continue;
        }
        if parent.node_type == NodeType::CodeFile {
            let name = child.properties.get_string("name").unwrap_or("").to_owned();
            declared.entry(edge.source_id).or_default().nodes.entry(name).or_default().insert(edge.target_id);
        } else if parent.node_type == NodeType::Class {
            members.entry(edge.source_id).or_default().push(edge.target_id);
        }
    }
    for id in path_of.keys() {
        let names = graph.get_node(*id).ok().and_then(|n| n.properties.get_string_list_compat("dart_top_level_names")).unwrap_or_default();
        declared.entry(*id).or_default().opaque.extend(names);
    }

    // Library scope (all files) and exported namespace (public names, exports; fixed point).
    let mut scope: HashMap<NodeId, Namespace> = HashMap::new();
    let mut exported: HashMap<NodeId, Namespace> = HashMap::new();
    for (lib, members_of) in &library_files {
        let mut ns = Namespace::default();
        for file in members_of {
            if let Some(d) = declared.get(file) {
                ns.merge(d, |_| true);
            }
        }
        exported.entry(*lib).or_default().merge(&ns, |n| !n.starts_with('_'));
        scope.insert(*lib, ns);
    }
    let exports: Vec<(NodeId, NodeId, usize)> = directives
        .iter()
        .flat_map(|(file, list)| list.iter().enumerate().filter(|(_, d)| d.kind == "export").map(move |(i, _)| (*file, i)))
        .map(|(file, i)| (library_of[&file], file, i))
        .collect();
    loop {
        let mut changed = false;
        for (lib, file, i) in &exports {
            let d = &directives[file][*i];
            let Some(target) = d.target.filter(|_| !d.conditional) else { continue };
            let source = exported.get(&library_of[&target]).cloned().unwrap_or_default();
            changed |= exported.entry(*lib).or_default().merge(&source, |n| d.visible(n));
        }
        if !changed {
            break;
        }
    }
    // Names a conditional (platform-dependent) directive brings: never resolved.
    let conditional_names = |d: &Directive| -> Namespace {
        let mut ns = Namespace::default();
        if let Some(target) = d.target {
            if let Some(e) = exported.get(&library_of[&target]) {
                ns.merge(e, |n| d.visible(n));
            }
        }
        ns
    };

    // Import namespaces visible from a file: its own imports and its enclosing parts'.
    let import_scope = |file: NodeId, prefix: Option<&str>| -> Namespace {
        let mut ns = Namespace::default();
        for f in ancestry(file) {
            for d in directives.get(&f).into_iter().flatten() {
                if d.kind != "import" || d.prefix.as_deref() != prefix {
                    continue;
                }
                if d.conditional {
                    let c = conditional_names(d);
                    ns.opaque.extend(c.nodes.into_keys());
                    ns.opaque.extend(c.opaque);
                    continue;
                }
                if let Some(target) = d.target {
                    if let Some(e) = exported.get(&library_of[&target]) {
                        ns.merge(e, |n| d.visible(n));
                    }
                }
            }
        }
        ns
    };
    let prefixes = |file: NodeId| -> HashSet<String> {
        ancestry(file)
            .iter()
            .flat_map(|f| directives.get(f).into_iter().flatten())
            .filter(|d| d.kind == "import")
            .filter_map(|d| d.prefix.clone())
            .collect()
    };

    let kind_of = |graph: &CodeGraph, id: NodeId| graph.get_node(id).ok().and_then(|n| n.properties.get_string("dart_kind").map(str::to_owned)).unwrap_or_default();
    let name_of = |graph: &CodeGraph, id: NodeId| graph.get_node(id).ok().and_then(|n| n.properties.get_string("name").map(str::to_owned)).unwrap_or_default();
    // A class name stands for its unnamed (or implicit default) constructor.
    let constructor = |graph: &CodeGraph, class: NodeId, named: Option<&str>| -> Option<NodeId> {
        let kind = kind_of(graph, class);
        let class_name = name_of(graph, class);
        let ctors: Vec<NodeId> = members.get(&class).into_iter().flatten().copied().filter(|m| matches!(kind_of(graph, *m).as_str(), "constructor" | "factory")).collect();
        let wanted = match named {
            Some(n) => format!("{class_name}.{n}"),
            None => class_name.clone(),
        };
        let found: Vec<NodeId> = ctors.iter().copied().filter(|c| name_of(graph, *c) == wanted).collect();
        match (found.as_slice(), named) {
            ([one], _) => Some(*one),
            ([], None) if ctors.is_empty() && kind == "class" => Some(class),
            _ => None,
        }
    };
    // `T.m()`: a static member or a named constructor declared by T.
    let static_member = |graph: &CodeGraph, class: NodeId, name: &str| -> Option<NodeId> {
        let class_name = name_of(graph, class);
        let qualified = format!("{class_name}.{name}");
        let found: Vec<NodeId> = members
            .get(&class)
            .into_iter()
            .flatten()
            .copied()
            .filter(|m| {
                let n = name_of(graph, *m);
                n == name || n == qualified
            })
            .collect();
        let [one] = found.as_slice() else { return None };
        let node = graph.get_node(*one).ok()?;
        let kind = node.properties.get_string("dart_kind").unwrap_or("");
        let callable = match kind {
            "constructor" | "factory" => name_of(graph, *one) == qualified,
            "method" => node.properties.get_bool("is_static") == Some(true),
            _ => false,
        };
        callable.then_some(*one)
    };
    // A declaration invoked by name: a top-level function, or a class's constructor.
    let invoked = |graph: &CodeGraph, id: NodeId| -> Option<NodeId> {
        let node = graph.get_node(id).ok()?;
        match (node.node_type, node.properties.get_string("dart_kind")) {
            (NodeType::Function, Some("function")) => Some(id),
            (NodeType::Class, _) => constructor(graph, id, None),
            _ => None,
        }
    };

    // Dart: every metadata use
    // (`annotation_uses`): `@Name(…)` names a class (its constructor runs), `@name` a constant; resolved as the file's
    // lexical lookup (library, then imports; `p.Name` through the import prefix): `References` owner → the repository
    // declaration (`dart_annotation_v1`). Recomputed on every pass.
    {
        const RESOLVER: &str = "dart_annotation_v1";
        let stale: Vec<_> = graph
            .iter_edges()
            .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER))
            .map(|(id, _)| id)
            .collect();
        for id in stale {
            let _ = graph.delete_edge(id);
        }
        let owners: Vec<(NodeId, NodeId, String)> = graph
            .iter_nodes()
            .filter(|(_, n)| n.properties.get_string("language") == Some("dart"))
            .filter_map(|(id, n)| {
                let file = files.get(n.properties.get_string("path")?).copied()?;
                Some((id, file, n.properties.get_string("annotation_uses")?.to_owned()))
            })
            .collect();
        let mut edges: std::collections::BTreeMap<(NodeId, NodeId), (String, std::collections::BTreeSet<String>)> = Default::default();
        for (owner, file, raw) in owners {
            let library = &scope[&library_of[&file]];
            let imports = import_scope(file, None);
            let file_prefixes = prefixes(file);
            for u in serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default() {
                let (Some(text), Some(element)) = (u["annotation"].as_str(), u["element"].as_str()) else { continue };
                let text = text.trim().trim_start_matches('@');
                let name: String = text[..text.find(['(', '<']).unwrap_or(text.len())].chars().filter(|c| !c.is_whitespace()).collect();
                let parts: Vec<&str> = name.split('.').collect();
                let target = match parts.as_slice() {
                    [p, n] if file_prefixes.contains(*p) => import_scope(file, Some(p)).unique(n),
                    [n] | [n, _] => {
                        if library.has(n) { library.unique(n) } else { imports.unique(n) }
                    }
                    _ => None,
                };
                if let Some(target) = target.filter(|t| *t != owner) {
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

    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("dart") && n.properties.get_string("unresolved_call_sites").is_some())
        .map(|(id, _)| id)
        .collect();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let Some(file) = node.properties.get_string("path").and_then(|p| files.get(p)).copied() else { continue };
        let library = &scope[&library_of[&file]];
        let imports = import_scope(file, None);
        let file_prefixes = prefixes(file);
        // Lexical lookup past the file: library, then imports.
        let lookup = |name: &str| -> Option<(NodeId, &'static str)> {
            if library.has(name) {
                return library.unique(name).map(|id| (id, "dart_library_scope_v1"));
            }
            imports.unique(name).map(|id| (id, "dart_import_scope_v1"))
        };
        let lookup_prefixed = |prefix: &str, name: &str| -> Option<NodeId> { import_scope(file, Some(prefix)).unique(name) };
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let total = sites.len();
        let mut remaining = Vec::new();
        for site in sites {
            let callee = site["callee"].as_str().unwrap_or("").to_owned();
            let target_name = site["targetName"].as_str().unwrap_or("");
            let resolved: Option<(NodeId, &'static str)> = match (site["reason"].as_str().unwrap_or(""), site["kind"].as_str().unwrap_or("")) {
                ("imported" | "imported_or_inherited", "method") => lookup(&callee).and_then(|(id, r)| invoked(graph, id).map(|t| (t, r))),
                ("not_in_file", "new") => {
                    let parts: Vec<&str> = callee.split('.').collect();
                    match parts.as_slice() {
                        [p, class, rest @ ..] if file_prefixes.contains(*p) && rest.len() <= 1 => lookup_prefixed(p, class)
                            .and_then(|c| constructor(graph, c, rest.first().copied()))
                            .map(|t| (t, "dart_import_prefix_v1")),
                        [class, rest @ ..] if rest.len() <= 1 => {
                            lookup(class).and_then(|(c, r)| constructor(graph, c, rest.first().copied()).map(|t| (t, r)))
                        }
                        _ => None,
                    }
                }
                ("import_prefix" | "imported_receiver", "method") => {
                    let receiver: Vec<&str> = target_name.split('.').collect();
                    match receiver.as_slice() {
                        // `p.f()` / `p.T()`
                        [p] if file_prefixes.contains(*p) => {
                            lookup_prefixed(p, &callee).and_then(|id| invoked(graph, id)).map(|t| (t, "dart_import_prefix_v1"))
                        }
                        // `T.m()` / `T.named()` with T imported (or of another part).
                        [class] => lookup(class).and_then(|(c, r)| static_member(graph, c, &callee).map(|t| (t, r))),
                        // `p.T.m()` / `p.T.named()`
                        [p, class] if file_prefixes.contains(*p) => lookup_prefixed(p, class)
                            .and_then(|c| static_member(graph, c, &callee))
                            .map(|t| (t, "dart_import_prefix_v1")),
                        _ => None,
                    }
                }
                _ => None,
            };
            let Some((callee_id, resolver)) = resolved else {
                remaining.push(site);
                continue;
            };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", resolver)
                .with("resolved_by", resolver)
                .with("is_direct", "true")
                .with("call_site_kind", site["kind"].as_str().unwrap_or("").to_owned())
                .with("call_site_target", site["target"].as_str().unwrap_or("").to_owned())
                .with("call_site_callee", callee.clone())
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            let _ = graph.add_edge(caller, callee_id, EdgeType::Calls, props);
        }
        if remaining.len() == total {
            continue;
        }
        let names: Vec<String> = remaining
            .iter()
            .filter(|s| s["isDirect"].as_bool() != Some(false))
            .filter_map(|s| s["callee"].as_str().map(str::to_owned))
            .fold(Vec::new(), |mut acc, n| {
                if !acc.contains(&n) {
                    acc.push(n);
                }
                acc
            });
        let props = node
            .properties
            .clone()
            .with("unresolved_calls", names)
            .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        let _ = graph.update_node_properties(caller, props);
    }

    // Supertypes named in another part of the library or imported.
    let classes: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("dart") && n.properties.get_string("dart_unresolved_supertypes").is_some())
        .map(|(id, _)| id)
        .collect();
    for class in classes {
        let node = graph.get_node(class).unwrap().clone();
        let Some(file) = node.properties.get_string("path").and_then(|p| files.get(p)).copied() else { continue };
        let library = &scope[&library_of[&file]];
        let imports = import_scope(file, None);
        let file_prefixes = prefixes(file);
        let refs: Vec<Value> = serde_json::from_str(node.properties.get_string("dart_unresolved_supertypes").unwrap()).unwrap_or_default();
        let total = refs.len();
        let mut remaining = Vec::new();
        for r in refs {
            let name = r["name"].as_str().unwrap_or("");
            let found = match r["prefix"].as_str() {
                Some(p) if file_prefixes.contains(p) => import_scope(file, Some(p)).unique(name).map(|id| (id, "dart_import_prefix_v1")),
                Some(_) => None,
                None if library.has(name) => library.unique(name).map(|id| (id, "dart_library_scope_v1")),
                None => imports.unique(name).map(|id| (id, "dart_import_scope_v1")),
            };
            let found = found.filter(|(id, _)| graph.get_node(*id).is_ok_and(|n| n.node_type == NodeType::Class));
            let Some((target, resolver)) = found else {
                remaining.push(r);
                continue;
            };
            let relation = r["relation"].as_str().unwrap_or("extends").to_owned();
            let edge = if relation == "implements" { EdgeType::Implements } else { EdgeType::Extends };
            let mut props = PropertyMap::new().with("dart_relation", relation).with("resolved_by", resolver);
            if let Some(line) = r["line"].as_i64() {
                props = props.with("ref_line", line);
            }
            let _ = graph.add_edge(class, target, edge, props);
        }
        if remaining.len() != total {
            let props = node.properties.clone().with("dart_unresolved_supertypes", serde_json::to_string(&remaining).unwrap());
            let _ = graph.update_node_properties(class, props);
        }
    }
}

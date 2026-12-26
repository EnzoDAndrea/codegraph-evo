// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Clojure calls
//! across namespaces. A site the file left unresolved resolves to the public `defn` of a namespace when the
//! namespace is proved and declared by exactly one file of the repository, and that file has exactly one
//! top-level definition of the name, a public `defn`:
//! - `alias/f`: the alias of exactly one namespace among the file's `:require`s (reader conditionals may bind
//!   one alias to two namespaces: no target);
//! - `ns.name/f`: a namespace written in full;
//! - `f` (unqualified, not a local binding): exactly one `:refer`/`:only` of the file lists `f`, and the file
//!   defines no top-level `f` itself.
//!
//! Private definitions (`defn-`, `^:private`) are never targets from another namespace.
//!
//! a macro, a multimethod, a protocol function and a var whose value is written as a function are
//! targets too (the methods of a record or of a multimethod define no name); `:rename`, `:refer :all` and `:use` name
//! what the namespace makes public.
//!
//! a site of one platform
//! (`clj`/`cljs`) sees only the files that platform loads for the namespace; common code needs one file, or the
//! same file and definition for both platforms.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Top-level definitions of one file by name: `Some(id)` for a function, `None` for anything else, whether it is private, the
/// reader-conditional branches around it.
type Definitions = HashMap<String, Vec<(Option<NodeId>, bool, Vec<codegraph_clojure::platform::Branch>)>>;

fn is_clojure(node: &codegraph::Node) -> bool {
    node.properties.get_string("language") == Some("clojure")
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    // Files per namespace, namespace per file.
    let mut files: HashMap<String, Vec<NodeId>> = HashMap::new();
    let mut namespace_of: HashMap<NodeId, String> = HashMap::new();
    let mut file_by_path: HashMap<String, NodeId> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        if node.node_type != NodeType::CodeFile || !is_clojure(node) {
            continue;
        }
        if let Some(path) = node.properties.get_string("path") {
            file_by_path.insert(path.to_owned(), id);
        }
        if let Some(namespace) = node.properties.get_string("clojure_namespace") {
            files.entry(namespace.to_owned()).or_default().push(id);
            namespace_of.insert(id, namespace.to_owned());
        }
    }
    if files.is_empty() {
        return;
    }
    // Top-level definitions per file and the libspecs the file requires.
    let mut definitions: HashMap<NodeId, Definitions> = HashMap::new();
    let mut aliases: HashMap<NodeId, HashMap<String, HashSet<String>>> = HashMap::new();
    let mut refers: HashMap<NodeId, HashMap<String, HashSet<String>>> = HashMap::new();
    let mut renames: HashMap<NodeId, HashMap<String, HashSet<(String, String)>>> = HashMap::new();
    let mut everything: HashMap<NodeId, Vec<(String, HashSet<String>)>> = HashMap::new();
    for (_, edge) in graph.iter_edges() {
        let Ok(file) = graph.get_node(edge.source_id) else { continue };
        if file.node_type != NodeType::CodeFile || !is_clojure(file) {
            continue;
        }
        let Ok(child) = graph.get_node(edge.target_id) else { continue };
        match (edge.edge_type, child.node_type) {
            (EdgeType::Contains, NodeType::Function | NodeType::Variable | NodeType::Class) => {
                let p = &child.properties;
                let Some(name) = p.get_string("name") else { continue };
                if p.get_string("synthetic_kind").is_some() {
                    continue;
                }
                if matches!(p.get_string("definition_kind"), Some("record_method" | "type_method" | "defmethod" | "closure")) {
                    continue;
                }
                let private = p.get_string("visibility") == Some("private")
                    || p.get_string("definition_kind") == Some("defn-")
                    || p.get_string("annotation_uses").is_some_and(|u| u.contains("\":private\""));
                let function = match child.node_type {
                    NodeType::Function => matches!(p.get_string("definition_kind"), Some("defn" | "defn-" | "defmacro" | "defmulti" | "protocol_method")),
                    NodeType::Variable => p.get_bool("clojure_function_value") == Some(true),
                    _ => false,
                };
                definitions
                    .entry(edge.source_id)
                    .or_default()
                    .entry(name.to_owned())
                    .or_default()
                    .push((function.then_some(edge.target_id), private, codegraph_clojure::platform::parse(p.get_string("clojure_reader_branches"))));
            }
            (EdgeType::Imports, NodeType::Module) => {
                let p = &child.properties;
                let Some(namespace) = p.get_string("name") else { continue };
                let sites: Vec<Value> = p.get_string("import_sites").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
                for site in sites {
                    // `:import` names Java classes, not namespaces.
                    if matches!(site["kind"].as_str(), Some(":import" | "import")) {
                        continue;
                    }
                    for pair in site["renames"].as_array().into_iter().flatten() {
                        if let (Some(local), Some(name)) = (pair[0].as_str(), pair[1].as_str()) {
                            renames.entry(edge.source_id).or_default().entry(local.to_owned()).or_default().insert((namespace.to_owned(), name.to_owned()));
                        }
                    }
                    if let Some(except) = site["allExcept"].as_array() {
                        let except = except.iter().filter_map(|e| e.as_str().map(str::to_owned)).collect();
                        everything.entry(edge.source_id).or_default().push((namespace.to_owned(), except));
                    }
                    if let Some(alias) = site["alias"].as_str() {
                        aliases.entry(edge.source_id).or_default().entry(alias.to_owned()).or_default().insert(namespace.to_owned());
                    }
                    for symbol in site["symbols"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                        refers.entry(edge.source_id).or_default().entry(symbol.to_owned()).or_default().insert(namespace.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    // `(defprotocol P (f [this]))` defines f in the namespace; its node is a member of P
    let protocol_functions: Vec<(NodeId, NodeId, String)> = graph.iter_nodes()
        .filter(|(_, n)| is_clojure(n) && n.properties.get_string("definition_kind") == Some("protocol_method"))
        .filter_map(|(id, n)| Some((*file_by_path.get(n.properties.get_string("path")?)?, id, n.properties.get_string("name")?.to_owned())))
        .collect();
    for (file, id, name) in protocol_functions {
        let branches = codegraph_clojure::platform::parse(graph.get_node(id).ok().and_then(|n| n.properties.get_string("clojure_reader_branches")));
        let list = definitions.entry(file).or_default().entry(name).or_default();
        if !list.iter().any(|(known, _, _)| *known == Some(id)) {
            list.push((Some(id), false, branches));
        }
    }
    let path_of: HashMap<NodeId, &str> = file_by_path.iter().map(|(path, id)| (*id, path.as_str())).collect();
    // the file of `namespace` loaded for the platform `p` (`clj`: `.clj`/`.cljc`, `cljs`:
    // `.cljs`/`.cljc`; a `.clj`/`.cljs` shadows the `.cljc` with the same path stem); None when not exactly one.
    let file_for = |namespace: &str, p: &str| -> Option<NodeId> {
        let own = match p {
            "clj" => ".clj",
            "cljs" => ".cljs",
            _ => return None,
        };
        let candidates: Vec<(NodeId, &str)> = files
            .get(namespace)?
            .iter()
            .filter_map(|id| path_of.get(id).map(|path| (*id, *path)))
            .filter(|(_, path)| path.ends_with(own) || path.ends_with(".cljc"))
            .collect();
        let kept: Vec<NodeId> = candidates
            .iter()
            .filter(|(_, path)| {
                let Some(stem) = path.strip_suffix(".cljc") else { return true };
                !candidates.iter().any(|(_, other)| other.strip_suffix(own) == Some(stem))
            })
            .map(|(id, _)| *id)
            .collect();
        match kept.as_slice() {
            [file] => Some(*file),
            _ => None,
        }
    };
    // a site read for one platform sees the definitions active for that platform
    let defined = |file: NodeId, name: &str, platform: Option<&str>, own: bool| -> Option<NodeId> {
        let found: Vec<Option<NodeId>> = definitions
            .get(&file)?
            .get(name)?
            .iter()
            .filter(|(_, _, branches)| platform.is_none_or(|p| codegraph_clojure::platform::active(branches, p)))
            .map(|(id, private, _)| id.filter(|_| own || !private))
            .collect();
        match found.as_slice() {
            [Some(id)] => Some(*id),
            _ => None,
        }
    };
    let in_file = |file: NodeId, name: &str, platform: Option<&str>| defined(file, name, platform, false);
    let target = |namespace: &str, name: &str, platform: Option<&str>| -> Option<NodeId> {
        match platform {
            Some(p @ ("clj" | "cljs")) => in_file(file_for(namespace, p)?, name, platform),
            Some(_) => {
                let [file] = files.get(namespace)?.as_slice() else { return None };
                in_file(*file, name, platform)
            }
            None => {
                if let [file] = files.get(namespace)?.as_slice() {
                    return in_file(*file, name, None);
                }
                // common code: both platforms must load the same file and definition
                let jvm = in_file(file_for(namespace, "clj")?, name, Some("clj"))?;
                let js = in_file(file_for(namespace, "cljs")?, name, Some("cljs"))?;
                (jvm == js).then_some(jvm)
            }
        }
    };

    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| is_clojure(n) && n.properties.get_string("unresolved_call_sites").is_some())
        .map(|(id, _)| id)
        .collect();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let Some(&file) = node.properties.get_string("path").and_then(|p| file_by_path.get(p)) else { continue };
        let own = namespace_of.get(&file);
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let total = sites.len();
        let mut remaining = Vec::new();
        for site in sites {
            let callee = site["callee"].as_str().unwrap_or("");
            // `(#'n/f 1)` calls what the var holds
            let callee = callee.trim_start_matches("#'");
            let platform = site["clojurePlatform"].as_str();
            let resolved = match (site["reason"].as_str(), callee.split_once('/')) {
                (Some("external_qualified_binding"), Some((qualifier, name))) if !qualifier.is_empty() && !name.is_empty() => {
                    // An alias shadows a namespace of the same name.
                    let namespace = match aliases.get(&file).and_then(|a| a.get(qualifier)) {
                        Some(set) if set.len() == 1 => set.iter().next().map(String::as_str),
                        Some(_) => None,
                        None => Some(qualifier),
                    };
                    namespace.filter(|ns| Some(*ns) != own.map(String::as_str)).and_then(|ns| target(ns, name, platform))
                }
                (Some("unproven_binding_or_macro"), None) => {
                    let defined_here = definitions.get(&file).is_some_and(|d| d.contains_key(callee));
                    let renamed = renames.get(&file).and_then(|r| r.get(callee));
                    match refers.get(&file).and_then(|r| r.get(callee)) {
                        Some(set) if set.len() == 1 && !defined_here && renamed.is_none() => set.iter().next().and_then(|ns| target(ns, callee, platform)),
                        Some(_) => None,
                        // a macro, multimethod, protocol function or var of the file
                        None if defined_here => defined(file, callee, platform, true),
                        None => match renamed {
                            Some(set) => set.iter().next().filter(|_| set.len() == 1).and_then(|(ns, name)| target(ns, name, platform)),
                            None => {
                                let found: HashSet<NodeId> = everything.get(&file).into_iter().flatten()
                                    .filter(|(_, except)| !except.contains(callee))
                                    .filter_map(|(ns, _)| target(ns, callee, platform)).collect();
                                found.iter().next().copied().filter(|_| found.len() == 1)
                            }
                        },
                    }
                }
                _ => None,
            };
            let Some(callee_id) = resolved else {
                remaining.push(site);
                continue;
            };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", "clojure_namespace_v1")
                .with("resolved_by", "clojure_namespace_v1")
                .with("is_direct", true)
                .with("binding", callee.to_owned())
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned())
                .with("invocation_kind", site["invocationKind"].as_str().unwrap_or("").to_owned());
            for (source, destination) in [
                ("line", "call_site_line"),
                ("column", "call_site_column"),
                ("endLine", "call_site_end_line"),
                ("endColumn", "call_site_end_column"),
                ("startByte", "call_site_start_byte"),
                ("endByte", "call_site_end_byte"),
            ] {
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
            .filter_map(|s| s["callee"].as_str().map(str::to_owned))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let props = node
            .properties
            .clone()
            .with("unresolved_calls", names)
            .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        let _ = graph.update_node_properties(caller, props);
    }
}

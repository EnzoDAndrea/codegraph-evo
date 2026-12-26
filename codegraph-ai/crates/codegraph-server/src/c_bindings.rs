// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! a C call site left unresolved
//! by the file's own resolver because its callee is not defined in the file (`external_or_macro_unproven`, a
//! direct call by identifier) binds to the unique non-`static` definition of that function in the repository when
//! a header the calling file includes directly declares its prototype (non-`static`). Several non-`static`
//! definitions (platform variants such as `sys/unix/process.c` and `sys/win/process.c`) leave the site unresolved
//! with reason `ambiguous`; a `static` definition is never a target, as it is invisible outside its file. A header
//! is included when its path ends with `/<name>` of an `#include "name"` of the calling file.
//!
//! - when no direct header declares the name, the prototype may come from the
//!   transitive closure of the `#include "…"` of the headers (each include resolved to one repository file:
//!   relative to the including file, else the unique file ending with `/<name>`); inside a header only the includes
//!   whose preprocessor branches are among the site's are followed (resolver `c_transitive_include_v1`).
//! - a site the file leaves open only because of preprocessor branches (`condition`,
//!   `conditionalReason`) sees the includes whose branches are among its own (same condition or an enclosing one),
//!   then the same rules (resolver `c_conditional_include_v1`, edge property `conditional`).
//! - a `c_include_v1` edge keeps
//!   the rule (branches of the target ignored) and carries `conditional` with the target's branch condition.
//! - a `static` (also `static inline`)
//!   definition of a header is the target of the direct calls of every file reaching that header through its
//!   `#include "…"` (directly or transitively, the site's branches as), resolver
//!   `c_header_static_v1`; the definition's preprocessor branches must be among the site's (OCaml `socketaddr.h`:
//!   `static inline` under `#ifdef __cplusplus`, a macro for C); several reachable headers defining the name leave
//!   the site `ambiguous`. A `static`
//!   definition of a `.c` file stays invisible outside it.
//! - The pass is idempotent: the sites it changes are kept in `c_include_original_sites` and restored, and its
//!   edges removed, before every run.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};

/// The only reason of the C resolver for a direct call whose callee is neither defined nor shadowed in the file.
const NOT_IN_FILE: &str = "external_or_macro_unproven";
/// a function defined further down in the file, whose prototype may be in an included header.
const BELOW: &str = "declaration_not_visible";
const DIRECT: &str = "c_include_v1";
const TRANSITIVE: &str = "c_transitive_include_v1";
const CONDITIONAL: &str = "c_conditional_include_v1";
const ORIGINAL: &str = "c_include_original_sites";
/// a call bound to a `static` definition of an included header.
const HEADER_STATIC: &str = "c_header_static_v1";

/// the `.c` files other C files include (`#include "module.c"`, as unit tests do), by the names written.
fn included_sources(graph: &CodeGraph) -> HashSet<String> {
    let mut out = HashSet::new();
    for (_, node) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::CodeFile) {
        let Some(raw) = node.properties.get_string("c_includes").filter(|raw| raw.contains(".c\"")) else { continue };
        let rows: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
        out.extend(rows.iter().filter_map(|r| r["name"].as_str()).filter(|n| n.ends_with(".c")).map(|n| n.trim_start_matches("./").to_owned()));
    }
    out
}

/// a C header (its `static` definitions are copied into every including file).
fn is_header(path: &str) -> bool {
    path.ends_with(".h")
}

fn included(path: &str, name: &str) -> bool {
    let name = name.trim_start_matches("./");
    !name.is_empty() && (path == name || path.ends_with(&format!("/{name}")))
}

/// `dir/name` with `.` and `..` segments folded; None when `..` leaves the root.
fn joined(dir: &str, name: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir.split('/').collect();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// the repository file an `#include "name"` of `from` denotes: relative to `from`, else the
/// unique file whose path ends with `/name`.
fn resolve_include(files: &BTreeSet<String>, from: &str, name: &str) -> Option<String> {
    let dir = from.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    if let Some(path) = joined(dir, name).filter(|p| files.contains(p)) {
        return Some(path);
    }
    let name = name.trim_start_matches("./");
    if name.is_empty() || name.split('/').any(|p| p == "..") {
        return None;
    }
    let suffix = format!("/{name}");
    let mut found = files.iter().filter(|f| f.as_str() == name || f.ends_with(&suffix));
    match (found.next(), found.next()) {
        (Some(only), None) => Some(only.clone()),
        _ => None,
    }
}

/// Every branch key of `include` is one of the site's.
fn active(include: &Value, site: &[Value]) -> bool {
    include.as_array().is_none_or(|keys| keys.iter().all(|k| site.contains(k)))
}

/// Two chains of branches that no configuration takes together: one condition taken in one and not in the other.
pub(super) fn exclusive(a: &Value, b: &Value) -> bool {
    let pairs = |v: &Value| -> Vec<(String, bool)> {
        v.as_array().into_iter().flatten().filter_map(Value::as_array).flatten()
            .filter_map(|p| Some((p[0].as_str()?.to_owned(), p[1].as_bool()?))).collect()
    };
    let b = pairs(b);
    pairs(a).iter().any(|(c, taken)| b.iter().any(|(other, x)| other == c && x != taken))
}

/// `A && !(B)` from the branch keys of a site.
fn condition_text(keys: &[Value]) -> String {
    condition_parts(keys).join(" && ")
}

/// the condition of the target of a `c_include_v1` edge: the definition's branch
/// keys outside the site's, then, when no declaration of the prototype is active for the site, the declarations'
/// conditions (one distinct ⇒ its parts joined, several ⇒ `(c1) || (c2)`). Empty: unconditional target.
fn target_condition(definition: &Value, declarations: &[Value], site: &[Value]) -> String {
    let outside = |keys: &Value| -> Vec<Value> {
        keys.as_array().into_iter().flatten().filter(|k| !site.contains(k)).cloned().collect()
    };
    let mut parts = condition_parts(&outside(definition));
    if !declarations.is_empty() && !declarations.iter().any(|d| active(d, site)) {
        let mut alternatives: Vec<Vec<String>> = Vec::new();
        for declaration in declarations {
            let part = condition_parts(&outside(declaration));
            if !alternatives.contains(&part) {
                alternatives.push(part);
            }
        }
        match alternatives.as_slice() {
            [one] => {
                for part in one {
                    if !parts.contains(part) {
                        parts.push(part.clone());
                    }
                }
            }
            many => {
                let any = many.iter().map(|c| format!("({})", c.join(" && "))).collect::<Vec<_>>().join(" || ");
                parts.push(if parts.is_empty() { any } else { format!("({any})") });
            }
        }
    }
    parts.join(" && ")
}

fn condition_parts(keys: &[Value]) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for key in keys {
        for pair in key.as_array().into_iter().flatten() {
            let (Some(c), Some(taken)) = (pair[0].as_str(), pair[1].as_bool()) else { continue };
            let part = if taken { c.to_owned() } else { format!("!({c})") };
            if !parts.contains(&part) {
                parts.push(part);
            }
        }
    }
    parts
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    // Idempotence: previous edges of the pass go, the sites they resolved come back.
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| {
            e.edge_type == EdgeType::Calls
                && matches!(e.properties.get_string("resolver"), Some(DIRECT | TRANSITIVE | CONDITIONAL | HEADER_STATIC))
        })
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let originals: Vec<_> = graph
        .iter_nodes()
        .filter_map(|(id, n)| {
            let raw = n.properties.get_string(ORIGINAL)?;
            let sites: Vec<Value> = serde_json::from_str(raw).ok()?;
            let names: Vec<String> = sites.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
            Some((
                id,
                n.properties.clone().with("unresolved_call_sites", raw).with("unresolved_calls", names)
                    .with("unresolved_count", sites.len() as i64),
            ))
        })
        .collect();
    for (id, props) in originals {
        let _ = graph.update_node_properties(id, props);
    }

    // non-`static` function definitions by name (C and C++: a C call may reach an `extern "C"` definition)
    // (with their preprocessor branches)
    let mut definitions: HashMap<String, Vec<(NodeId, Value)>> = HashMap::new();
    // non-`static` prototypes by file, then name
    let mut prototypes: HashMap<String, HashSet<String>> = HashMap::new();
    // the local `#include "…"` names of each C file
    let mut includes: HashMap<NodeId, Vec<String>> = HashMap::new();
    let mut callers: Vec<NodeId> = Vec::new();
    // `static` definitions of C headers by (header, name)
    let mut header_statics: HashMap<(String, String), Vec<(NodeId, Value)>> = HashMap::new();
    let included_c = included_sources(graph);
    let is_included_source = |path: &str| path.ends_with(".c") && included_c.iter().any(|name| included(path, name.trim_start_matches("../")));
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        let language = p.get_string("language");
        if let (NodeType::Function, Some("c"), Some(name), Some(path), true) = (
            node.node_type,
            language,
            p.get_string("name"),
            p.get_string("path"),
            p.get_bool("is_static") == Some(true) && p.get_bool("is_signature") != Some(true),
        ) {
            if is_header(path) || is_included_source(path) {
                let branches = p.get_string("c_branches").and_then(|b| serde_json::from_str(b).ok()).unwrap_or(Value::Array(Vec::new()));
                header_statics.entry((path.to_owned(), name.to_owned())).or_default().push((id, branches));
            }
        }
        // (every function of an included `.c` file: also the ones another file could call through a prototype)
        if let (NodeType::Function, Some("c"), Some(name), Some(path), false, false) =
            (node.node_type, language, p.get_string("name"), p.get_string("path"), p.get_bool("is_static") == Some(true), p.get_bool("is_signature") == Some(true))
        {
            if is_included_source(path) {
                let branches = p.get_string("c_branches").and_then(|b| serde_json::from_str(b).ok()).unwrap_or(Value::Array(Vec::new()));
                header_statics.entry((path.to_owned(), name.to_owned())).or_default().push((id, branches));
            }
        }
        // a `static` function is no target, but it stays a caller (its sites were skipped before)
        if let (NodeType::Function, Some("c" | "cpp"), Some(name), Some(path), false) = (
            node.node_type,
            language,
            p.get_string("name"),
            p.get_string("path"),
            p.get_bool("is_static") == Some(true),
        ) {
            if p.get_bool("is_signature") == Some(true) {
                prototypes.entry(path.to_owned()).or_default().insert(name.to_owned());
            } else {
                let branches = p.get_string("c_branches").and_then(|b| serde_json::from_str(b).ok());
                definitions.entry(name.to_owned()).or_default().push((id, branches.unwrap_or(Value::Array(Vec::new()))));
            }
        }
        if language == Some("c")
            && matches!(node.node_type, NodeType::Function | NodeType::CodeFile)
            && p.get_string("unresolved_call_sites").is_some_and(|s| s.contains(NOT_IN_FILE) || s.contains(BELOW))
        {
            callers.push(id);
        }
    }
    if callers.is_empty() || (prototypes.is_empty() && header_statics.is_empty()) {
        return;
    }
    for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Imports) {
        let (Ok(file), Ok(module)) = (graph.get_node(edge.source_id), graph.get_node(edge.target_id)) else { continue };
        if file.node_type != NodeType::CodeFile
            || file.properties.get_string("language") != Some("c")
            || module.properties.get_string("is_system") == Some("true")
        {
            continue;
        }
        if let Some(name) = module.properties.get_string("name") {
            includes.entry(edge.source_id).or_default().push(name.to_owned());
        }
    }
    let mut files: HashMap<String, NodeId> = HashMap::new();
    let mut paths: BTreeSet<String> = BTreeSet::new();
    // each C file's `#include "…"` with its branches
    let mut branched: HashMap<String, Vec<(String, Value)>> = HashMap::new();
    // the branches of each prototype of a C file
    let mut prototype_branches: HashMap<String, HashMap<String, Vec<Value>>> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        if node.node_type == NodeType::CodeFile {
            if let Some(path) = node.properties.get_string("path") {
                files.insert(path.to_owned(), id);
                paths.insert(path.to_owned());
                if let Some(raw) = node.properties.get_string("c_prototype_branches") {
                    prototype_branches.insert(path.to_owned(), serde_json::from_str(raw).unwrap_or_default());
                }
                if let Some(raw) = node.properties.get_string("c_includes") {
                    let rows: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
                    branched.insert(
                        path.to_owned(),
                        rows.iter()
                            .filter_map(|r| Some((r["name"].as_str()?.to_owned(), r["condition"].clone())))
                            .collect(),
                    );
                }
            }
        }
    }
    // a prototype of a C header counts only if one of its declarations is in branches of the site
    let declares = |header: &str, name: &str, chain: &[Value]| -> bool {
        prototype_branches
            .get(header)
            .is_none_or(|all| all.get(name).is_some_and(|decls| decls.iter().any(|b| active(b, chain))))
    };
    // `chain` None: the base rule (any prototype of a direct header, unchanged)
    let headers_declaring = |names: &[String], chain: Option<&[Value]>| -> HashSet<String> {
        prototypes
            .iter()
            .filter(|(header, _)| names.iter().any(|name| included(header, name)))
            .flat_map(|(header, declared)| declared.iter().filter(|n| chain.is_none_or(|c| declares(header, n, c))).cloned())
            .collect()
    };
    // the branch chains of every declaration of `name` in the direct headers declaring it
    // (a header without `c_prototype_branches` counts as one unconditional declaration)
    let direct_prototypes = |names: &[String], name: &str| -> Vec<Value> {
        let mut out = Vec::new();
        for (header, declared) in &prototypes {
            if !declared.contains(name) || !names.iter().any(|n| included(header, n)) {
                continue;
            }
            match prototype_branches.get(header).map(|all| all.get(name)) {
                Some(Some(decls)) => out.extend(decls.iter().cloned()),
                _ => out.push(Value::Array(Vec::new())),
            }
        }
        out
    };
    // the names declared by the headers each file includes directly (any branch)
    let mut declared_cache: HashMap<NodeId, HashSet<String>> = HashMap::new();
    // (header declaring, name) reached transitively from a file for a branch chain
    let mut closure_cache: HashMap<(String, String), HashMap<String, String>> = HashMap::new();
    let mut closure = |file: &str, direct: &[String], chain: &[Value]| -> HashMap<String, String> {
        let key = (file.to_owned(), serde_json::to_string(&(direct, chain)).unwrap_or_default());
        closure_cache
            .entry(key)
            .or_insert_with(|| {
                let mut seen: BTreeSet<String> = BTreeSet::new();
                let mut stack: Vec<String> = direct.iter().filter_map(|n| resolve_include(&paths, file, n)).collect();
                while let Some(header) = stack.pop() {
                    if !seen.insert(header.clone()) {
                        continue;
                    }
                    for (name, condition) in branched.get(&header).into_iter().flatten() {
                        if active(condition, chain) {
                            if let Some(next) = resolve_include(&paths, &header, name) {
                                stack.push(next);
                            }
                        }
                    }
                }
                let mut declared: HashMap<String, String> = HashMap::new();
                for header in &seen {
                    for name in prototypes.get(header).into_iter().flatten() {
                        if declares(header, name, chain) {
                            declared.entry(name.clone()).or_insert_with(|| header.clone());
                        }
                    }
                }
                declared
            })
            .clone()
    };
    // the headers a file reaches through its `#include "…"` (direct and transitive, any
    // branch of the site's chain, as)
    let mut reach_cache: HashMap<(String, String), BTreeSet<String>> = HashMap::new();
    let mut reachable = |file: &str, direct: &[String], chain: &[Value]| -> BTreeSet<String> {
        let key = (file.to_owned(), serde_json::to_string(&(direct, chain)).unwrap_or_default());
        reach_cache
            .entry(key)
            .or_insert_with(|| {
                let mut seen: BTreeSet<String> = BTreeSet::new();
                let mut stack: Vec<String> = direct.iter().filter_map(|n| resolve_include(&paths, file, n)).collect();
                while let Some(header) = stack.pop() {
                    if !seen.insert(header.clone()) {
                        continue;
                    }
                    for (name, condition) in branched.get(&header).into_iter().flatten() {
                        if active(condition, chain) {
                            if let Some(next) = resolve_include(&paths, &header, name) {
                                stack.push(next);
                            }
                        }
                    }
                }
                seen
            })
            .clone()
    };
    callers.sort();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let Some(path) = node.properties.get_string("path").map(str::to_owned) else { continue };
        let Some(file) = files.get(&path).copied() else { continue };
        let direct_names = includes.get(&file).cloned().unwrap_or_default();
        let visible = declared_cache.entry(file).or_insert_with(|| headers_declaring(&direct_names, None)).clone();
        let raw = node.properties.get_string("unresolved_call_sites").unwrap_or("[]").to_owned();
        let sites: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            let name = site["callee"].as_str().unwrap_or("").to_owned();
            let conditional = site["conditionalReason"].as_str() == Some(NOT_IN_FILE)
                && matches!(site["reason"].as_str(), Some("conditional_context" | "uncertain_function_context"));
            let below = site["reason"].as_str() == Some(BELOW);
            if !(conditional || below || site["reason"].as_str() == Some(NOT_IN_FILE)) || site["isDirect"].as_bool() != Some(true) {
                remaining.push(site);
                continue;
            }
            // a `static` definition of a header the file reaches is the function the site
            // calls (the header's text is part of the file); several such headers: ambiguous
            if !header_statics.is_empty() && !below {
                let chain: Vec<Value> = if conditional { site["condition"].as_array().cloned().unwrap_or_default() } else { Vec::new() };
                let names: Vec<String> = if conditional {
                    branched.get(&path).into_iter().flatten().filter(|(_, c)| active(c, &chain)).map(|(n, _)| n.clone()).collect()
                } else {
                    direct_names.clone()
                };
                // the definition's preprocessor branches must be among the site's (`#ifdef __cplusplus` never binds a
                // C site outside such a branch)
                let targets: Vec<(String, NodeId)> = reachable(&path, &names, &chain)
                    .into_iter()
                    .flat_map(|h| {
                        let chain = &chain;
                        header_statics
                            .get(&(h.clone(), name.clone()))
                            .into_iter()
                            .flatten()
                            .filter(move |(_, branches)| active(branches, chain))
                            .map(move |(id, _)| (h.clone(), *id))
                    })
                    .collect();
                match targets.as_slice() {
                    [(header, target)] => {
                        changed = true;
                        let mut props = PropertyMap::new()
                            .with("resolver", HEADER_STATIC)
                            .with("resolved_by", HEADER_STATIC)
                            .with("resolver_evidence_version", 1i64)
                            .with("resolution_status", "resolved_static")
                            .with("is_direct", true)
                            .with("binding", name.clone())
                            .with("declared_in", header.clone())
                            .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
                        if conditional {
                            let text = condition_text(site["condition"].as_array().map(Vec::as_slice).unwrap_or(&[]));
                            if !text.is_empty() {
                                props = props.with("conditional", text);
                            }
                        }
                        for (source, destination) in [
                            ("line", "call_site_line"),
                            ("column", "call_site_column"),
                            ("endLine", "call_site_end_line"),
                            ("endColumn", "call_site_end_column"),
                        ] {
                            if let Some(value) = site[source].as_i64() {
                                props = props.with(destination, value);
                            }
                        }
                        let _ = graph.add_edge(caller, *target, EdgeType::Calls, props);
                        continue;
                    }
                    [_, _, ..] => {
                        site["reason"] = "ambiguous".into();
                        changed = true;
                        remaining.push(site);
                        continue;
                    }
                    [] => {}
                }
            }
            let site_chain: Vec<Value> = if conditional { site["condition"].as_array().cloned().unwrap_or_default() } else { Vec::new() };
            // a header the file includes may define the function `static inline` in another branch
            // (`#ifndef NDEBUG` prototype, `#else` definition), or in another platform's header of the same name
            let elsewhere: Vec<(String, NodeId, Value)> = if below || header_statics.keys().all(|(_, n)| *n != name) {
                Vec::new()
            } else {
                let reached = reachable(&path, &direct_names, &site_chain);
                header_statics.iter()
                    .filter(|((header, n), _)| *n == name && (direct_names.iter().any(|d| included(header, d)) || reached.contains(header)))
                    .flat_map(|((header, _), all)| all.iter().map(|(id, branches)| (header.clone(), *id, branches.clone())))
                    // (`#ifdef __cplusplus` is no part of a C file)
                    .filter(|(_, _, branches)| !branches.to_string().contains(r#"__cplusplus)",true"#)).collect()
            };
            // which header declares the name, and by which rule
            let found: Option<(&str, Option<String>)> = if conditional {
                let chain: Vec<Value> = site["condition"].as_array().cloned().unwrap_or_default();
                let active_names: Vec<String> = branched
                    .get(&path)
                    .into_iter()
                    .flatten()
                    .filter(|(_, condition)| active(condition, &chain))
                    .map(|(name, _)| name.clone())
                    .collect();
                if headers_declaring(&active_names, Some(&chain)).contains(&name) {
                    Some((CONDITIONAL, None))
                } else if let Some(h) = closure(&path, &active_names, &chain).get(&name) {
                    Some((CONDITIONAL, Some(h.clone())))
                } else {
                    // as for a call outside `#if`, the prototype counts in any branch of a header the
                    // file includes there: the header may set the site's own condition (`#define SCHEDULER_SUPPORT`)
                    headers_declaring(&active_names, None).contains(&name).then_some((CONDITIONAL, None))
                }
            } else if visible.contains(&name) {
                Some((DIRECT, None))
            } else {
                closure(&path, &direct_names, &[]).get(&name).map(|h| (TRANSITIVE, Some(h.clone())))
            };
            // one header with the definitions of the configurations that exclude each other, and the
            // prototype of an external one for the others: a target per build
            let per_build: Option<Vec<NodeId>> = elsewhere.first().filter(|(header, ..)| elsewhere.iter().all(|(h, ..)| h == header)).and_then(|(header, ..)| {
                let apart = elsewhere.iter().enumerate().all(|(i, (_, _, a))| elsewhere[i + 1..].iter().all(|(_, _, b)| exclusive(a, b)));
                let declared = prototype_branches.get(header).and_then(|all| all.get(&name)).cloned().unwrap_or_default();
                let external: Vec<NodeId> = definitions.get(&name).into_iter().flatten().map(|(id, _)| *id).collect();
                let mut targets: Vec<NodeId> = elsewhere.iter().map(|(_, id, _)| *id).collect();
                if !declared.is_empty() {
                    if external.len() != 1 || !declared.iter().all(|d| elsewhere.iter().all(|(_, _, b)| exclusive(d, b))) {
                        return None;
                    }
                    targets.push(external[0]);
                }
                (apart && targets.len() > 1).then_some(targets)
            });
            let found = found.or_else(|| per_build.as_ref().map(|_| (if conditional { CONDITIONAL } else { TRANSITIVE }, Some(elsewhere[0].0.clone()))));
            let Some((resolver, declared_in)) = found else {
                remaining.push(site);
                continue;
            };
            let chain: Vec<Value> = if conditional { site["condition"].as_array().cloned().unwrap_or_default() } else { Vec::new() };
            // the definitions the call may reach: the file's own first
            let own: Vec<(NodeId, Value)> = definitions.get(&name).into_iter().flatten()
                .filter(|(id, _)| graph.get_node(*id).ok().and_then(|n| n.properties.get_string("path")) == Some(path.as_str())).cloned().collect();
            let found_definitions = if below { Some(&own) } else { definitions.get(&name) };
            // the external definition alone is no proof then
            if !elsewhere.is_empty() {
                {
                    changed = true;
                    // (platforms: `static inline` in the header of one, a function of its own file in another)
                    let platforms = || -> Option<Vec<NodeId>> {
                        let mut all: Vec<(String, NodeId)> = elsewhere.iter().map(|(h, id, _)| (h.clone(), *id)).collect();
                        for (id, _) in definitions.get(&name).into_iter().flatten() {
                            all.push((graph.get_node(*id).ok()?.properties.get_string("path")?.to_owned(), *id));
                        }
                        let files: HashSet<&String> = all.iter().map(|(f, _)| f).collect();
                        (files.len() == all.len() && (2..=16).contains(&all.len()) && !all.iter().any(|(f, _)| *f == path)).then(|| all.into_iter().map(|(_, id)| id).collect())
                    };
                    let Some(targets) = per_build.or_else(platforms) else {
                        site["reason"] = "ambiguous".into();
                        remaining.push(site);
                        continue;
                    };
                    let count = targets.len();
                    for target in targets {
                        let mut props = PropertyMap::new()
                            .with("resolver", resolver)
                            .with("resolved_by", resolver)
                            .with("resolver_evidence_version", 1i64)
                            .with("resolution_status", "resolved_static")
                            .with("is_direct", true)
                            .with("binding", name.clone())
                            .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
                        for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("endLine", "call_site_end_line"), ("endColumn", "call_site_end_column")] {
                            if let Some(value) = site[source].as_i64() {
                                props = props.with(destination, value);
                            }
                        }
                        let _ = graph.add_edge(caller, target, EdgeType::Calls, crate::watcher::type_flow::alternative_props(props, "cfg_alternative", count));
                    }
                    continue;
                }
            }
            // definitions of the declared function in different source files (`a_linux.c`, `a_windows.c`), none of them
            // the caller's: one per build
            let platforms: Option<Vec<NodeId>> = found_definitions.filter(|all| (2..=16).contains(&all.len()) && !below).and_then(|all| {
                let nodes: Vec<_> = all.iter().filter_map(|(id, _)| graph.get_node(*id).ok()).collect();
                let files: HashSet<&str> = nodes.iter().filter_map(|n| n.properties.get_string("path")).filter(|f| !is_header(f) && *f != path.as_str()).collect();
                let count = |n: &codegraph::Node| n.properties.get_string_list_compat("parameters").map(|p| p.len());
                // (or in one file, in branches that exclude each other)
                let apart = (0..all.len()).all(|i| (i + 1..all.len()).all(|j| {
                    nodes.len() == all.len() && nodes[i].properties.get_string("path") != nodes[j].properties.get_string("path") || exclusive(&all[i].1, &all[j].1)
                }));
                let elsewhere = nodes.iter().all(|n| n.properties.get_string("path").is_some_and(|f| !is_header(f) && f != path));
                ((files.len() == all.len() || apart && elsewhere) && nodes.iter().all(|n| count(n) == count(nodes[0]))).then(|| all.iter().map(|(id, _)| *id).collect())
            });
            if let Some(targets) = platforms {
                changed = true;
                let count = targets.len();
                for target in targets {
                    let mut props = PropertyMap::new()
                        .with("resolver", resolver)
                        .with("resolved_by", resolver)
                        .with("resolver_evidence_version", 1i64)
                        .with("resolution_status", "resolved_static")
                        .with("is_direct", true)
                        .with("binding", name.clone())
                        .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
                    for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("endLine", "call_site_end_line"), ("endColumn", "call_site_end_column")] {
                        if let Some(value) = site[source].as_i64() {
                            props = props.with(destination, value);
                        }
                    }
                    let _ = graph.add_edge(caller, target, EdgeType::Calls, crate::watcher::type_flow::alternative_props(props, "cfg_alternative", count));
                }
                continue;
            }
            let (target, target_branches) = match found_definitions.map(Vec::as_slice) {
                // a definition in preprocessor branches binds only a site in those branches
                // (through a direct header the rule stays: any branch, marked)
                Some([(target, branches)]) if matches!(resolver, DIRECT | CONDITIONAL) || active(branches, &chain) => (*target, branches.clone()),
                Some([_, _, ..]) => {
                    site["reason"] = "ambiguous".into();
                    changed = true;
                    remaining.push(site);
                    continue;
                }
                _ => {
                    remaining.push(site);
                    continue;
                }
            };
            changed = true;
            let mut props = PropertyMap::new()
                .with("resolver", resolver)
                .with("resolved_by", resolver)
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("is_direct", true)
                .with("binding", name.clone())
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            if let Some(header) = declared_in {
                props = props.with("declared_in", header);
            }
            if conditional {
                let text = condition_text(site["condition"].as_array().map(Vec::as_slice).unwrap_or(&[]));
                if !text.is_empty() {
                    props = props.with("conditional", text);
                }
            } else if resolver == DIRECT {
                // the edge stays and carries the condition of the target's branch
                let text = target_condition(&target_branches, &direct_prototypes(&direct_names, &name), &chain);
                if !text.is_empty() {
                    props = props.with("conditional", text);
                }
            }
            for (source, destination) in [
                ("line", "call_site_line"),
                ("column", "call_site_column"),
                ("endLine", "call_site_end_line"),
                ("endColumn", "call_site_end_column"),
            ] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            let _ = graph.add_edge(caller, target, EdgeType::Calls, props);
        }
        if !changed {
            continue;
        }
        let names: Vec<String> = remaining.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
        let mut props = node
            .properties
            .clone()
            .with("unresolved_count", remaining.len() as i64)
            .with("unresolved_calls", names)
            .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        if node.properties.get_string(ORIGINAL).is_none() {
            props = props.with(ORIGINAL, raw);
        }
        let _ = graph.update_node_properties(caller, props);
    }
}

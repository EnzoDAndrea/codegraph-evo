// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// SPDX-License-Identifier: Apache-2.0

//! a direct call `f<…>(…)` or `ns::f<…>(…)`
//! left open by the crate for `template_context` (a call inside a template: two-phase lookup) binds to the function
//! template `f` when the ordinary lookup from the caller's namespaces (innermost first; for `ns::f`, `ns` looked up
//! from them) reaches exactly one repository function template of that name whose parameters accept the site's
//! argument count (a declaration and the definition of one template count once: the definition is the target).
//! The explicit template arguments make `f` a template-id for the ordinary lookup at the definition, and argument
//! dependent lookup cannot add another repository template when the repository has a single one of that name in the
//! namespace reached. Anything else stays open (`ambiguous` when several templates qualify). Resolver
//! `cpp_template_id_v1`; idempotent: the caller's sites are kept in `cpp_template_id_original` and restored, and the
//! pass's edges removed, before every run.
use super::{arity, plain_name};
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::HashMap;

const RESOLVER: &str = "cpp_template_id_v1";
const ORIGINAL: &str = "cpp_template_id_original";

/// Before the C++ passes: this pass's edges go, its callers get their sites back.
pub(super) fn restore(graph: &mut CodeGraph) {
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.get_string("resolver") == Some(RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let originals: Vec<(NodeId, String)> = graph
        .iter_nodes()
        .filter_map(|(id, n)| n.properties.get_string(ORIGINAL).map(|o| (id, o.to_owned())))
        .collect();
    for (id, raw) in originals {
        let Ok(node) = graph.get_node(id) else { continue };
        let sites: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
        let names: Vec<String> = sites.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
        let mut props = node.properties.clone();
        props.remove(ORIGINAL);
        let props = props
            .with("unresolved_call_sites", raw)
            .with("unresolved_calls", names)
            .with("unresolved_count", sites.len() as i64);
        let _ = graph.update_node_properties(id, props);
    }
}

/// `f<a, b<c>>` -> `f`; `ns::f<T>` -> `ns::f`; None unless the callee is a name followed by one template argument
/// list (a scope with template arguments, `A<int>::f`, is not a template-id call of a function).
fn template_id(callee: &str) -> Option<String> {
    let callee: String = callee.split_whitespace().collect();
    let open = callee.find('<')?;
    if !callee.ends_with('>') {
        return None;
    }
    let mut depth = 0i64;
    for (i, c) in callee.char_indices().skip(open) {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 && i + 1 != callee.len() {
                    return None;
                }
            }
            _ => {}
        }
    }
    let name = callee[..open].trim_start_matches("::");
    (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':')).then(|| name.to_owned())
}

/// The namespaces of a qualified function name, innermost first, ending with the global one (`""`).
fn namespaces(caller: &str) -> Vec<String> {
    let parts: Vec<&str> = caller.split("::").collect();
    let mut out: Vec<String> = (0..parts.len()).rev().map(|n| parts[..n].join("::")).collect();
    out.dedup();
    out
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    // function templates by qualified name: (node, definition, arity)
    let mut templates: HashMap<String, Vec<(NodeId, bool, Option<(usize, usize, bool)>)>> = HashMap::new();
    let mut callers: Vec<NodeId> = Vec::new();
    for (id, n) in graph.iter_nodes() {
        let p = &n.properties;
        if n.node_type != NodeType::Function || p.get_string("language") != Some("cpp") {
            continue;
        }
        if p.get_string("cpp_template_signature").is_some() && p.get_string("parent_class").is_none() {
            let name = p.get_string("qualified_name").or_else(|| p.get_string("name")).unwrap_or("");
            let definition = p.contains_key("body_prefix");
            templates.entry(plain_name(name)).or_default().push((id, definition, arity(p)));
        }
        if p.get_string("unresolved_call_sites").is_some_and(|s| s.contains("\"template_context\"") && s.contains('<')) {
            callers.push(id);
        }
    }
    if templates.is_empty() {
        return;
    }
    callers.sort_unstable();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let p = &node.properties;
        let caller_name = plain_name(p.get_string("qualified_name").or_else(|| p.get_string("name")).unwrap_or(""));
        let raw = p.get_string("unresolved_call_sites").unwrap_or("[]").to_owned();
        let sites: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
        let mut remaining = Vec::new();
        let mut changed = false;
        for mut site in sites {
            let Some(name) = (site["reason"].as_str() == Some("template_context"))
                .then(|| site["callee"].as_str().and_then(template_id))
                .flatten()
            else {
                remaining.push(site);
                continue;
            };
            let arguments = site["arguments"].as_u64().map(|a| a as usize);
            // ordinary lookup: the innermost namespace where the name exists decides
            let found = namespaces(&caller_name).into_iter().find_map(|ns| {
                let key = if ns.is_empty() { name.clone() } else { format!("{ns}::{name}") };
                templates.get(&key).filter(|v| !v.is_empty())
            });
            let Some(found) = found else {
                remaining.push(site);
                continue;
            };
            let accepts = |a: &Option<(usize, usize, bool)>| match (a, arguments) {
                (Some((total, required, variadic)), Some(n)) => n >= *required && (n <= *total || *variadic),
                _ => true,
            };
            let definitions: Vec<NodeId> = found.iter().filter(|(_, d, a)| *d && accepts(a)).map(|(id, _, _)| *id).collect();
            let target = match definitions.as_slice() {
                [one] => *one,
                [] => {
                    remaining.push(site);
                    continue;
                }
                _ => {
                    site["reason"] = "ambiguous".into();
                    changed = true;
                    remaining.push(site);
                    continue;
                }
            };
            changed = true;
            let mut props = PropertyMap::new()
                .with("resolver", RESOLVER)
                .with("resolved_by", RESOLVER)
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("is_direct", true)
                .with("binding", name.clone())
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            for (source, destination) in
                [("line", "call_site_line"), ("column", "call_site_column"), ("endLine", "call_site_end_line"), ("endColumn", "call_site_end_column")]
            {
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

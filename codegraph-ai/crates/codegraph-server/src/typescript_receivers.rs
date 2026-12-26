// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the method a
//! TS/JS call `x.m(…)`, `this.m(…)` or `C.m(…)` provably calls, from the class the parser proved for the receiver
//! (`tsReceiver` on the open site): the class's own callable method of that name and staticity, else along the only
//! resolved `extends` edge; a member declared otherwise, an unresolved `extends` or no declaration keeps it open.

use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::HashSet;

const RESOLVER: &str = "typescript_receiver_type_v1";
const CTOR_VALUE_RESOLVER: &str = "typescript_constructor_value_v1";

/// `new X(…)` / `new ns.X(…)` with `X` a module-level `const` whose value is neither a
/// function nor a class: its `Variable` node.
fn constructor_value(graph: &CodeGraph, bindings: &mut codegraph_typescript::ModuleBindingIndex, path: &str, site: &Value, at: Option<usize>) -> Option<NodeId> {
    if site["kind"].as_str() != Some("new") || !matches!(site["reason"].as_str(), Some("indirect" | "missing_binding")) {
        return None;
    }
    let callee = site["rawCallee"].as_str().or_else(|| site["callee"].as_str())?;
    let (module, name) = bindings.resolve_const_value(path, callee, at)?;
    let found: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| {
            n.node_type == NodeType::Variable
                && n.properties.get_string("path") == Some(module.as_str())
                && n.properties.get_string("name") == Some(name.as_str())
                && n.properties.get_string("declaration_keyword") == Some("const")
        })
        .map(|(id, _)| id)
        .collect();
    let [one] = found[..] else { return None };
    Some(one)
}

/// The class a receiver denotes in the caller's file `path`.
fn class_of(graph: &CodeGraph, bindings: &mut codegraph_typescript::ModuleBindingIndex, path: &str, receiver: &Value, at: Option<usize>) -> Option<NodeId> {
    let is_class = |id: NodeId| graph.get_node(id).is_ok_and(|n| n.node_type == NodeType::Class);
    let local = |name: &str| {
        let found: Vec<NodeId> = graph
            .iter_nodes()
            .filter(|(_, n)| n.node_type == NodeType::Class && n.properties.get_string("path") == Some(path) && n.properties.get_string("name") == Some(name))
            .map(|(id, _)| id)
            .collect();
        match found[..] {
            [one] => Some(one),
            _ => None,
        }
    };
    if let Some(start) = receiver["classStart"].as_i64() {
        let found: Vec<NodeId> = graph
            .iter_nodes()
            .filter(|(_, n)| {
                n.node_type == NodeType::Class
                    && n.properties.get_string("path") == Some(path)
                    && n.properties.get_int("declaration_start_byte") == Some(start)
            })
            .map(|(id, _)| id)
            .collect();
        let [one] = found[..] else { return None };
        return Some(one);
    }
    if let Some(name) = receiver["type"].as_str() {
        return match bindings.resolve_type(path, name) {
            Some(id) => is_class(id).then_some(id),
            None => local(name),
        };
    }
    // `C.m(…)`: the imported value `C` is the class itself
    let value = receiver["value"].as_str()?;
    bindings.resolve_at(path, value, at).filter(|id| is_class(*id))
}

/// The method `member` (static or not) of `class` or its superclasses.
fn member_of(graph: &CodeGraph, class: NodeId, member: &str, is_static: bool) -> Option<NodeId> {
    let mut current = class;
    let mut seen = HashSet::new();
    for _ in 0..16 {
        if !seen.insert(current) {
            return None;
        }
        let node = graph.get_node(current).ok()?;
        let start = node.properties.get_int("declaration_start_byte")?;
        let methods: Vec<NodeId> = graph
            .get_neighbors(current, codegraph::Direction::Outgoing)
            .ok()?
            .into_iter()
            .filter(|id| {
                graph.get_node(*id).is_ok_and(|m| {
                    m.node_type == NodeType::Function
                        && m.properties.get_int("typescript_class_start_byte") == Some(start)
                        && m.properties.get_string("name").map(|n| n.rsplit("::").next().unwrap_or(n)) == Some(member)
                })
            })
            .collect();
        let callable: Vec<NodeId> = methods
            .iter()
            .copied()
            .filter(|id| {
                graph.get_node(*id).is_ok_and(|m| {
                    m.properties.get_bool("typescript_callable_method") == Some(true)
                        && m.properties.get_bool("typescript_method_static") == Some(is_static)
                })
            })
            .collect();
        let declared = node.properties.get_string_list_compat("typescript_member_names").unwrap_or_default();
        let named = declared.iter().filter(|n| *n == member).count();
        let overloads = node.properties.get_string_list_compat("typescript_overload_names").unwrap_or_default().iter().any(|n| n == member);
        match (callable.as_slice(), named) {
            // one declaration, the callable method itself (its overload signatures share its symbol)
            ([one], 1) if methods.len() == 1 => return Some(*one),
            (_, 0) if methods.is_empty() && !overloads => {}
            // a field, accessor, signature, overload or a member of the other staticity
            _ => return None,
        }
        // the superclass: the only `extends` edge to a class, when the class has an `extends` clause
        node.properties.get_string("typescript_extends")?;
        let supers: Vec<NodeId> = graph
            .get_neighbors(current, codegraph::Direction::Outgoing)
            .ok()?
            .into_iter()
            .filter(|id| graph.get_node(*id).is_ok_and(|n| n.node_type == NodeType::Class))
            .filter(|id| graph.get_edges_between(current, *id).ok().is_some_and(|edges| {
                edges.iter().any(|e| graph.get_edge(*e).is_ok_and(|e| e.edge_type == EdgeType::Extends))
            }))
            .collect();
        let [parent] = supers[..] else { return None };
        current = parent;
    }
    None
}

pub(super) fn resolve(graph: &mut CodeGraph, bindings: &mut codegraph_typescript::ModuleBindingIndex) {
    // the previous pass: its edges go (the sites came back from the originals)
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls && matches!(e.properties.get_string("resolver"), Some(RESOLVER | CTOR_VALUE_RESOLVER)))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let callers: Vec<(NodeId, String, Vec<Value>)> = graph
        .iter_nodes()
        .filter_map(|(id, n)| {
            let raw = n.properties.get_string("unresolved_call_sites").filter(|s| s.contains("\"tsReceiver\"") || s.contains("\"kind\":\"new\""))?;
            let path = n.properties.get_string("path")?.to_owned();
            Some((id, path, serde_json::from_str(raw).ok()?))
        })
        .collect();
    let mut outcomes = Vec::new();
    for (caller, path, sites) in callers {
        if !bindings.has_module(&path) {
            continue;
        }
        let mut remaining = Vec::new();
        let mut resolved = Vec::new();
        for site in sites {
            let at = site["startByte"].as_u64().map(|b| b as usize);
            let target = match site.get("tsReceiver") {
                Some(r) => class_of(graph, bindings, &path, r, at)
                    .and_then(|class| member_of(graph, class, r["member"].as_str()?, r["static"].as_bool()?))
                    .map(|t| (t, RESOLVER)),
                None => constructor_value(graph, bindings, &path, &site, at).map(|t| (t, CTOR_VALUE_RESOLVER)),
            };
            match target {
                Some(t) => resolved.push((t, site)),
                None => remaining.push(site),
            }
        }
        if !resolved.is_empty() {
            outcomes.push((caller, remaining, resolved));
        }
    }
    for (caller, remaining, resolved) in outcomes {
        for ((target, resolver), site) in &resolved {
            let mut props = PropertyMap::new()
                .with("resolver", *resolver)
                .with("resolved_by", *resolver)
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("binding", site["callee"].as_str().unwrap_or("").to_owned())
                .with("is_direct", true)
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            for (source, destination) in [
                ("line", "call_site_line"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte"),
                ("endLine", "call_site_end_line"), ("column", "call_site_column"), ("endColumn", "call_site_end_column"),
            ] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            if let (Some(line), Some(name)) = (site["line"].as_i64(), site["nameLine"].as_i64()) {
                props = props.with("call_site_line", name).with("call_site_start_line", line);
            }
            if let Some(raw) = site["rawCallee"].as_str() {
                props = props.with("call_site_callee", raw);
            }
            if let Some(kind) = site["kind"].as_str() {
                props = props.with("call_site_kind", kind);
            }
            let _ = graph.add_edge(caller, *target, EdgeType::Calls, props);
        }
        if let Ok(node) = graph.get_node(caller) {
            let names: Vec<String> = remaining.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
            let props = node
                .properties
                .clone()
                .with("unresolved_count", remaining.len() as i64)
                .with("unresolved_calls", names)
                .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap_or_else(|_| "[]".to_owned()));
            let _ = graph.update_node_properties(caller, props);
        }
    }
}

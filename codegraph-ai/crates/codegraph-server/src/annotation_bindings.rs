// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// SPDX-License-Identifier: Apache-2.0

//! annotation, decorator and attribute uses
//! (`annotation_uses` on the owning node) resolved to their repository declarations, per language.
//!
//! Python: a decorator is an expression the scope (module or class) evaluates; the
//! Python resolver already binds its call (`python_scoped_v1`, at the decorator's line, `binding` = written callee).
//! Each decorator of a function or class, closest to the `def`/`class` first, takes the call edge of its scope with
//! that binding between the end of the previous definition and the definition's first line: `References`
//! owner → that target (`python_decorator_v1`). An unresolved decorator call gives nothing.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

const PYTHON: &str = "python_decorator_v1";

/// The callee of a decorator as written: `@app.route("/x")` -> `app.route`.
pub(crate) fn callee(text: &str) -> String {
    let text = text.trim().trim_start_matches('@');
    text[..text.find('(').unwrap_or(text.len())].chars().filter(|c| !c.is_whitespace()).collect()
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    python(graph);
}

fn python(graph: &mut CodeGraph) {
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(PYTHON))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let python = |n: &codegraph::Node| n.properties.get_string("language") == Some("python");
    // the definitions of each file (start, end) and its decorated owners
    let mut spans: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
    let mut owners = Vec::new();
    for (id, n) in graph.iter_nodes().filter(|(_, n)| python(n)) {
        if !matches!(n.node_type, NodeType::Function | NodeType::Class | NodeType::Interface) {
            continue;
        }
        let Some(path) = n.properties.get_string("path") else { continue };
        let (start, end) = (n.properties.get_int("line_start").unwrap_or(0), n.properties.get_int("line_end").unwrap_or(0));
        spans.entry(path.to_owned()).or_default().push((start, end));
        if let Some(raw) = n.properties.get_string("annotation_uses") {
            let uses: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
            owners.push((id, path.to_owned(), start, uses));
        }
    }
    // decorator call edges: (path, binding) -> [(line, source scope, target)]
    let mut calls: HashMap<(String, String), Vec<(i64, NodeId, NodeId)>> = HashMap::new();
    for (_, e) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Calls) {
        let (Some(binding), Some(line)) = (e.properties.get_string("binding"), e.properties.get_int("call_site_line")) else { continue };
        let Ok(source) = graph.get_node(e.source_id) else { continue };
        if !matches!(source.node_type, NodeType::CodeFile | NodeType::Class) || !python(source) {
            continue;
        }
        let Some(path) = source.properties.get_string("path") else { continue };
        calls.entry((path.to_owned(), binding.to_owned())).or_default().push((line, e.source_id, e.target_id));
    }
    let mut edges: Vec<(NodeId, NodeId, String, BTreeSet<String>)> = Vec::new();
    for (owner, path, start, uses) in owners {
        // decorators lie after the end of the previous definition that ends before this one starts
        let floor = spans.get(&path).into_iter().flatten().filter(|(_, end)| *end < start).map(|(_, end)| *end).max().unwrap_or(0);
        let mut limit = start;
        for u in uses.iter().rev() {
            let (Some(text), Some(element)) = (u["annotation"].as_str(), u["element"].as_str()) else { continue };
            let name = callee(text);
            let candidates = calls.get(&(path.clone(), name.clone()));
            let chosen = candidates
                .into_iter()
                .flatten()
                .filter(|(line, _, _)| *line > floor && *line < limit)
                .max_by_key(|(line, _, _)| *line);
            if let Some(&(line, _, target)) = chosen {
                limit = line;
                if target != owner {
                    edges.push((owner, target, name, BTreeSet::from([element.to_owned()])));
                }
            }
        }
    }
    edges.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
    edges.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    for (from, to, name, elements) in edges {
        let props = PropertyMap::new()
            .with("resolver", PYTHON)
            .with("resolved_by", PYTHON)
            .with("resolution_status", "resolved_static")
            .with("binding", name)
            .with("annotated_elements", elements.into_iter().collect::<Vec<String>>());
        let _ = graph.add_edge(from, to, EdgeType::References, props);
    }
}

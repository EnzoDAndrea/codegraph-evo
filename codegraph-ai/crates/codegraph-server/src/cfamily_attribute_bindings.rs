// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// SPDX-License-Identifier: Apache-2.0

//! the sites of
//! attribute macros a C, C++ or Objective-C file does not define (`cfamily_attribute_macro_sites`, written by
//! `codegraph_parser_api::cfamily_attributes::annotate` on the owner nodes) expanded with the definitions
//! (`cfamily_attribute_macros`) of the files the site's file sees: its `#include` closure, and for a header the
//! translation units reaching it (a header no unit reaches sees its own closure), its own file included. Every
//! attribute becomes an `annotation_uses` entry with `macro`, `macro_file` and `conditional` (several or `#if`
//! variants). Idempotent: the entries with `macro_file` are removed and rebuilt from the current graph on every run.
//! Unexpanded names go to the file's `cfamily_external_attribute_macros`: `not_included` (an attribute macro of the
//! repository the file does not see), `external_macro` (a macro-convention name the repository defines nowhere).
use super::cpp_bindings::{cfamily_file, TranslationUnits};
use codegraph::{CodeGraph, Direction, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::cfamily_attributes::{
    definition_from_json, expand, macro_convention, MacroDefinition, MacroKind, MACROS_PROPERTY, OTHER_MACROS_PROPERTY,
    SITES_PROPERTY,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const EXTERNAL: &str = "cfamily_external_attribute_macros";

fn list(p: &PropertyMap, key: &str) -> Vec<Value> {
    p.get_string(key).and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
}

/// The C-family file a node belongs to (the node itself, or the file containing it).
fn file_of(graph: &CodeGraph, id: NodeId, files: &HashMap<NodeId, String>) -> Option<String> {
    let mut current = id;
    for _ in 0..64 {
        if let Some(path) = files.get(&current) {
            return Some(path.clone());
        }
        let parents = graph.get_neighbors_by_edge_type(current, Direction::Incoming, EdgeType::Contains).ok()?;
        current = *parents.iter().min()?;
    }
    None
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    // the entries of the previous run go (pattern: properties removed in place)
    let stale: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| {
            n.properties.get_string("annotation_uses").is_some_and(|s| s.contains("\"macro_file\""))
                || n.properties.contains_key(EXTERNAL)
        })
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let Ok(node) = graph.get_node_mut(id) else { continue };
        let mut uses = list(&node.properties, "annotation_uses");
        let before = uses.len();
        uses.retain(|u| u.get("macro_file").is_none());
        if uses.is_empty() {
            node.properties.remove("annotation_uses");
        } else if uses.len() != before {
            node.properties.insert("annotation_uses", Value::Array(uses).to_string());
        }
        node.properties.remove(EXTERNAL);
        // (the update persists the whole node, without the removed keys)
        let _ = graph.update_node_properties(id, PropertyMap::new());
    }

    // definitions of the repository: name -> (file, definition)
    let mut files: HashMap<NodeId, String> = HashMap::new();
    let mut definitions: HashMap<String, Vec<(String, MacroDefinition)>> = HashMap::new();
    let mut defined: HashSet<String> = HashSet::new();
    for (id, node) in graph.iter_nodes() {
        let Some(path) = cfamily_file(node) else { continue };
        files.insert(id, path.to_owned());
        for v in list(&node.properties, MACROS_PROPERTY) {
            if let Some(d) = definition_from_json(&v) {
                defined.insert(d.name.clone());
                definitions.entry(d.name.clone()).or_default().push((path.to_owned(), d));
            }
        }
        for v in list(&node.properties, OTHER_MACROS_PROPERTY) {
            if let Some(name) = v.as_str() {
                defined.insert(name.to_owned());
            }
        }
    }
    let sited: Vec<(NodeId, Vec<Value>)> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.contains_key(SITES_PROPERTY))
        .map(|(id, n)| (id, list(&n.properties, SITES_PROPERTY)))
        .collect();
    if sited.is_empty() {
        return;
    }
    // names the repository declares (a typedef'd `UINT32` is not an external macro)
    let declared: HashSet<String> = graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type != NodeType::CodeFile)
        .filter_map(|(_, n)| n.properties.get_string("name"))
        .map(|name| name.rsplit("::").next().unwrap_or(name).to_owned())
        .collect();
    let attribute_names: HashSet<&str> = definitions
        .iter()
        .filter(|(_, ds)| ds.iter().any(|(_, d)| matches!(d.kind, MacroKind::Attribute { .. })))
        .map(|(name, _)| name.as_str())
        .collect();
    let mut units = TranslationUnits::with_files(graph, cfamily_file);
    let mut visibles: HashMap<String, HashSet<String>> = HashMap::new();
    let mut additions: Vec<(NodeId, Vec<Value>)> = Vec::new();
    let mut unexpanded: BTreeMap<String, BTreeSet<(String, &'static str)>> = BTreeMap::new();
    for (id, sites) in sited {
        let Some(path) = file_of(graph, id, &files) else { continue };
        let visible = visibles
            .entry(path.clone())
            .or_insert_with(|| {
                let mut v = units.visible(&path).unwrap_or_else(|| units.closure(&path));
                v.insert(path.clone());
                v
            })
            .clone();
        let lookup = |name: &str| -> Vec<(MacroDefinition, Option<String>)> {
            definitions
                .get(name)
                .into_iter()
                .flatten()
                .filter(|(file, _)| visible.contains(file))
                .map(|(file, d)| (d.clone(), Some(file.clone())))
                .collect()
        };
        let mut added = Vec::new();
        for site in sites {
            let (Some(element), Some(name)) = (site["element"].as_str(), site["macro"].as_str()) else { continue };
            let args: Option<Vec<String>> =
                site["args"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect());
            let expansion = expand(name, args.as_deref(), &lookup);
            if expansion.items.is_empty() {
                if expansion.unknown {
                    let reason = if attribute_names.contains(name) {
                        Some("not_included")
                    } else if macro_convention(name) && !defined.contains(name) && !declared.contains(name) {
                        Some("external_macro")
                    } else {
                        None
                    };
                    if let Some(reason) = reason {
                        unexpanded.entry(path.clone()).or_default().insert((name.to_owned(), reason));
                    }
                }
                continue;
            }
            for (item, file) in expansion.items {
                let mut v = serde_json::json!({"element": element, "annotation": item.name});
                if let Some(value) = item.value {
                    v["value"] = Value::String(value);
                }
                v["macro"] = Value::String(name.to_owned());
                v["macro_file"] = Value::String(file.unwrap_or_else(|| path.clone()));
                if expansion.conditional {
                    v["conditional"] = Value::Bool(true);
                }
                if !added.contains(&v) {
                    added.push(v);
                }
            }
        }
        if !added.is_empty() {
            additions.push((id, added));
        }
    }
    for (id, added) in additions {
        let Ok(node) = graph.get_node(id) else { continue };
        let mut props = node.properties.clone();
        let mut uses = list(&props, "annotation_uses");
        for v in added {
            if !uses.contains(&v) {
                uses.push(v);
            }
        }
        props.insert("annotation_uses", Value::Array(uses).to_string());
        let _ = graph.update_node_properties(id, props);
    }
    let by_path: HashMap<&str, NodeId> = files.iter().map(|(id, p)| (p.as_str(), *id)).collect();
    for (path, names) in unexpanded {
        let Some(id) = by_path.get(path.as_str()) else { continue };
        let Ok(node) = graph.get_node(*id) else { continue };
        let mut props = node.properties.clone();
        let value: Vec<Value> =
            names.into_iter().map(|(name, reason)| serde_json::json!({"macro": name, "reason": reason})).collect();
        props.insert(EXTERNAL, Value::Array(value).to_string());
        let _ = graph.update_node_properties(*id, props);
    }
}

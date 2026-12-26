// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the tables a question needs to find its nodes without reading the whole graph: by file, by name,
//! by the name of an open call. Computed from the graph the first time they are asked for, and again after a change.

use super::node_props;
use codegraph::{CodeGraph, Node, NodeId, NodeType};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

type ByText = HashMap<Box<str>, Vec<NodeId>>;

/// Every list is in ascending order of identifier, each node once.
#[derive(Default)]
pub(crate) struct Lookup {
    by_path: ByText,
    /// Functions by [`name_key`] of their simple name.
    functions: ByText,
    /// Functions by the simple name of a decorator they carry (`@app.route("/")` → `route`).
    decorated: ByText,
    /// Nodes holding an open call site, by the simple name of the callee.
    open_calls: ByText,
    /// The same for the nodes of a case-insensitive language, by lowercase name.
    open_calls_folded: ByText,
    /// Nodes holding an unproven type use, by the name written.
    open_types: ByText,
    /// Files read with a syntax error.
    parse_errors: HashSet<Box<str>>,
}

/// Only what the tables need of a stored site: a few hundred thousand of them are read at once.
#[derive(serde::Deserialize)]
struct Site<'a> {
    #[serde(borrow, default)]
    callee: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    name: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    kind: Option<std::borrow::Cow<'a, str>>,
}

fn sites<'a>(node: &'a Node, property: &str) -> Vec<Site<'a>> {
    node.properties.get_string(property).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default()
}

/// the stored open calls of a node whose callee passes `wanted`; the others, most of them, are only
/// skipped over, not read into values.
pub(crate) fn open_calls_to(node: &Node, wanted: impl Fn(&str) -> bool) -> Vec<serde_json::Value> {
    let Some(raw) = node.properties.get_string("unresolved_call_sites") else { return Vec::new() };
    let Ok(stored) = serde_json::from_str::<Vec<&serde_json::value::RawValue>>(raw) else { return Vec::new() };
    stored
        .into_iter()
        .filter(|site| match serde_json::from_str::<Site>(site.get()) {
            Ok(site) => wanted(site.callee.as_deref().unwrap_or("")),
            Err(_) => wanted(""),
        })
        .filter_map(|site| serde_json::from_str(site.get()).ok())
        .collect()
}

/// A simple name as its language compares it.
pub(crate) fn name_key(simple: &str, language: &str) -> String {
    if node_props::is_case_insensitive_language(language) { simple.to_ascii_lowercase() } else { simple.to_owned() }
}

/// simple name of a decorator attribute (`@app.route("/")` → `route`), None for an
/// attribute that is not a decorator.
pub(crate) fn decorator_simple_name(attribute: &str) -> Option<String> {
    let rest = attribute.trim().strip_prefix('@')?;
    let head = rest.split('(').next().unwrap_or("").trim();
    (!head.is_empty()).then(|| node_props::simple_callee_name(head))
}

fn add(table: &mut ByText, key: &str, id: NodeId) {
    if key.is_empty() {
        return;
    }
    match table.get_mut(key) {
        Some(ids) => {
            if ids.last() != Some(&id) {
                ids.push(id);
            }
        }
        None => {
            table.insert(key.into(), vec![id]);
        }
    }
}

fn get<'a>(table: &'a ByText, key: &str) -> &'a [NodeId] {
    table.get(key).map(Vec::as_slice).unwrap_or_default()
}

impl Lookup {
    pub(crate) fn of(graph: &CodeGraph) -> Arc<Self> {
        graph.derived(Self::build)
    }

    fn build(graph: &CodeGraph) -> Self {
        let mut out = Self::default();
        for (id, node) in graph.iter_nodes() {
            let language = node_props::language(node);
            let path = node_props::path(node);
            add(&mut out.by_path, path, id);
            match node.node_type {
                NodeType::Function => {
                    add(&mut out.functions, &name_key(&node_props::simple_callee_name(node_props::name(node)), language), id);
                    for attribute in node.properties.get_string_list_compat("attributes").unwrap_or_default() {
                        if let Some(name) = decorator_simple_name(&attribute) {
                            add(&mut out.decorated, &name, id);
                        }
                    }
                }
                NodeType::CodeFile if node.properties.get_bool("parse_error").unwrap_or(false) => {
                    out.parse_errors.insert(path.into());
                }
                _ => {}
            }
            let fold = node_props::is_case_insensitive_language(language);
            for site in sites(node, "unresolved_call_sites") {
                let name = node_props::simple_callee_name(site.callee.as_deref().unwrap_or(""));
                if fold {
                    add(&mut out.open_calls_folded, &name.to_ascii_lowercase(), id);
                }
                add(&mut out.open_calls, &name, id);
            }
            for site in sites(node, "unresolved_reference_sites").iter().filter(|s| s.kind.as_deref() == Some("type")) {
                add(&mut out.open_types, site.name.as_deref().unwrap_or(""), id);
            }
        }
        for table in [&mut out.by_path, &mut out.functions, &mut out.decorated, &mut out.open_calls, &mut out.open_calls_folded, &mut out.open_types] {
            for ids in table.values_mut() {
                ids.sort_unstable();
                ids.dedup();
                ids.shrink_to_fit();
            }
        }
        out
    }

    /// The nodes of a file.
    pub(crate) fn in_file(&self, path: &str) -> &[NodeId] {
        get(&self.by_path, path)
    }

    /// The functions whose simple name is `key` ([`name_key`] of their language).
    pub(crate) fn functions(&self, key: &str) -> &[NodeId] {
        get(&self.functions, key)
    }

    /// The functions named exactly `name` (any language, the whole name).
    pub(crate) fn functions_named(&self, graph: &CodeGraph, name: &str) -> Vec<NodeId> {
        let simple = node_props::simple_callee_name(name);
        let folded = simple.to_ascii_lowercase();
        let mut ids = self.functions(&simple).to_vec();
        if folded != simple {
            ids.extend(self.functions(&folded));
        }
        ids.retain(|id| graph.get_node(*id).is_ok_and(|node| node_props::name(node) == name));
        ids
    }

    /// The functions carrying the decorator `name`.
    pub(crate) fn decorated(&self, name: &str) -> &[NodeId] {
        get(&self.decorated, name)
    }

    /// The nodes holding an open call to one of `names`; with `fold` also, for the case-insensitive languages, in another case.
    pub(crate) fn open_callers<'a>(&self, names: impl IntoIterator<Item = &'a str>, fold: bool) -> Vec<NodeId> {
        let mut ids = Vec::new();
        for name in names {
            ids.extend(get(&self.open_calls, name));
            if fold {
                ids.extend(get(&self.open_calls_folded, &name.to_ascii_lowercase()));
            }
        }
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// The nodes holding an unproven use of the type `name`.
    pub(crate) fn open_type_users(&self, name: &str) -> &[NodeId] {
        get(&self.open_types, name)
    }

    /// The files read with a syntax error.
    pub(crate) fn parse_errors(&self) -> &HashSet<Box<str>> {
        &self.parse_errors
    }
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// Added by CodeGraph Manager, 2026-10-25:.
// SPDX-License-Identifier: Apache-2.0

//! Memory → code links that survive graph generations.
//!
//! A memory outlives the graph generation its links were written against (memories live in
//! PostgreSQL, the graph in immutable RocksDB generations), and NodeIds are not stable across
//! generations. A link therefore records the symbol identity (path relative to the source root,
//! qualified name, kind) and is resolved against the served graph: `resolved` (same NodeId, same
//! identity), `relinked` (unique node with that identity under another NodeId), `stale` (no node, or
//! several, with that identity: never linked by name alone) or `unverified` (a link written before
//! identities existed: its NodeId is reported as is, without a claim).

use crate::domain::node_props;
use codegraph::{CodeGraph, NodeId};
use codegraph_memory::{CodeIdentity, CodeLink};
use std::collections::HashMap;

/// The identity of a graph node, as links record it.
pub(crate) fn identity_of(graph: &CodeGraph, id: NodeId) -> Option<CodeIdentity> {
    let node = graph.get_node(id).ok()?;
    let name = node_props::name(node);
    let qualified = node.properties.get_string("qualified_name").unwrap_or(name);
    if qualified.is_empty() {
        return None;
    }
    Some(CodeIdentity {
        path: crate::domain::scope::relative_path(node_props::path(node)),
        qualified_name: qualified.to_owned(),
        kind: format!("{:?}", node.node_type),
    })
}

/// How one link resolves in the served graph.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Resolution {
    pub status: &'static str,
    pub node_id: Option<NodeId>,
}

/// Identity → nodes of the served graph, built once per response.
#[derive(Default)]
pub(crate) struct Resolver {
    index: Option<HashMap<CodeIdentity, Vec<NodeId>>>,
}

impl Resolver {
    fn nodes(&mut self, graph: &CodeGraph, identity: &CodeIdentity) -> &[NodeId] {
        let index = self.index.get_or_insert_with(|| {
            let mut index: HashMap<CodeIdentity, Vec<NodeId>> = HashMap::new();
            for (id, _) in graph.iter_nodes() {
                if let Some(identity) = identity_of(graph, id) {
                    index.entry(identity).or_default().push(id);
                }
            }
            index
        });
        index.get(identity).map(Vec::as_slice).unwrap_or(&[])
    }

    pub(crate) fn resolve(&mut self, graph: &CodeGraph, link: &CodeLink) -> Resolution {
        let recorded = link.node_id.parse::<NodeId>().ok();
        let Some(identity) = &link.identity else {
            return Resolution { status: "unverified", node_id: recorded.filter(|id| graph.get_node(*id).is_ok()) };
        };
        if let Some(id) = recorded {
            if identity_of(graph, id).as_ref() == Some(identity) {
                return Resolution { status: "resolved", node_id: Some(id) };
            }
        }
        match self.nodes(graph, identity) {
            [single] => Resolution { status: "relinked", node_id: Some(*single) },
            _ => Resolution { status: "stale", node_id: None },
        }
    }
}

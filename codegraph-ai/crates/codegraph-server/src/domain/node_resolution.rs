// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Converts the zero-based tool position to one-based, looks nodes
//   up per file through an index, and breaks ties deterministically when choosing the closest node.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Node resolution — unified find_nearest_node.

use codegraph::{CodeGraph, NodeId};

use crate::domain::node_props;

/// Find the nearest function/symbol node at or near a given line in a file.
///
/// Strategy:
/// 1. Exact containment: find nodes whose line range contains target_line (prefer tightest fit)
/// 2. Fallback: find nearest node by proximity (prefer forward-looking, penalize backward)
///
/// Returns (node_id, used_fallback) where used_fallback is true if no exact containment was found.
pub(crate) fn find_nearest_node(
    graph: &CodeGraph,
    file_path: &str,
    target_line: u32,
) -> Option<(NodeId, bool)> {
    let target_line = target_line.saturating_add(1); // Tool/LSP input is zero-based; parser ranges are one-based.
                                                     // Strategy 1: Exact containment (prefer tightest — smallest range)
    // (several symbols of one line,: the first in the text, then the outer one: always the same answer)
    let order = |id: NodeId, node: &codegraph::Node| {
        let first = |keys: [&str; 2]| keys.iter().find_map(|k| node.properties.get_int(k)).unwrap_or(i64::MAX);
        (first(["declaration_start_byte", "col_start"]), id)
    };
    let mut best_exact: Option<(NodeId, u32, (i64, NodeId))> = None; // (id, range_size, order)

    // the nodes of the file, not of the repository
    let lookup = crate::domain::lookup::Lookup::of(graph);
    let in_file = || lookup.in_file(file_path).iter().filter_map(|&id| graph.get_node(id).ok().map(|node| (id, node)));
    for (node_id, node) in in_file() {
        let start = node_props::line_start(node);
        let end = node_props::line_end(node);
        if target_line >= start && target_line <= end {
            let range_size = end.saturating_sub(start);
            let place = order(node_id, node);
            if best_exact.is_none_or(|(_, size, at)| (range_size, place) < (size, at)) {
                best_exact = Some((node_id, range_size, place));
            }
        }
    }
    if let Some((id, ..)) = best_exact {
        return Some((id, false));
    }

    // Strategy 2: Nearest by proximity (prefer forward, penalize backward)
    let mut best_fallback: Option<(NodeId, i64, (i64, NodeId))> = None;
    for (node_id, node) in in_file() {
        let start = node_props::line_start(node) as i64;
        let end = node_props::line_end(node) as i64;
        let target = target_line as i64;

        let distance = if start > target {
            start - target // Forward — preferred
        } else {
            (target - end) + 1000 // Backward — penalized
        };

        let place = order(node_id, node);
        if best_fallback.is_none_or(|(_, least, at)| (distance, place) < (least, at)) {
            best_fallback = Some((node_id, distance, place));
        }
    }

    best_fallback.map(|(id, ..)| (id, true))
}

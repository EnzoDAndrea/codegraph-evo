// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// Added by CodeGraph Manager, 2026-12-25:.
// SPDX-License-Identifier: Apache-2.0

//! The short form of `get_callers` and `get_callees`.
//!
//!
//! It is made from the full answer, never from the graph: the functions, lines, states and counts are the same by
//! construction. What the full form repeats (the path), never changes (columns 0 and 10000) or leaves empty is left out.

use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// `compact: true` of a call tool; anything but a boolean is an invalid argument.
pub(crate) fn asked(args: &Value) -> Result<bool, &'static str> {
    match args.get("compact") {
        None | Some(Value::Null) => Ok(false),
        Some(value) => value.as_bool().ok_or("INDEX_ARGUMENT_INVALID"),
    }
}

/// The lines of the sites that `keep` admits, in order and once each.
fn lines(sites: &[Value], keep: impl Fn(&Value) -> bool) -> Vec<i64> {
    sites.iter().filter(|s| keep(s)).filter_map(|s| s["line"].as_i64()).collect::<BTreeSet<_>>().into_iter().collect()
}

fn put(entry: &mut Map<String, Value>, key: &str, value: Value) {
    let empty = match &value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        _ => false,
    };
    if !empty {
        entry.insert(key.into(), value);
    }
}

/// Entries under their file, both in the order of the full answer.
fn by_file(entries: impl Iterator<Item = (Value, Value)>, key: &str) -> Vec<Value> {
    let mut files: Vec<(Value, Vec<Value>)> = Vec::new();
    let mut place: std::collections::HashMap<String, usize> = Default::default();
    for (file, entry) in entries {
        let at = *place.entry(file.as_str().unwrap_or("").to_owned()).or_insert_with(|| {
            files.push((file, Vec::new()));
            files.len() - 1
        });
        files[at].1.push(entry);
    }
    files.into_iter().map(|(file, entries)| json!({"file": file, key: entries})).collect()
}

fn function(call: &Value) -> (Value, Value) {
    let symbol = &call["symbol"];
    let none = Vec::new();
    let sites = call["callSites"].as_array().unwrap_or(&none);
    let mut entry = Map::new();
    put(&mut entry, "name", symbol["name"].clone());
    put(&mut entry, "nodeId", call["node_id"].clone());
    put(&mut entry, "line", symbol["location"]["line"].clone());
    put(&mut entry, "endLine", symbol["location"]["end_line"].clone());
    let mut calls = lines(sites, |_| true);
    if sites.is_empty() {
        calls.extend(call["call_site"]["line"].as_i64());
    }
    put(&mut entry, "calls", json!(calls));
    put(&mut entry, "alternatives", json!(lines(sites, |s| !s["alternatives"].is_null())));
    put(&mut entry, "unevaluated", json!(lines(sites, |s| s["unevaluated"] == true)));
    put(&mut entry, "unproven", json!(lines(sites, |s| s["grade"].is_string() && s["grade"] != "resolved_static")));
    let unlocated = sites.iter().filter(|s| !s["line"].is_i64()).count();
    if unlocated > 0 {
        entry.insert("unlocated".into(), json!(unlocated));
    }
    if call["depth"].as_u64().is_some_and(|depth| depth > 1) {
        put(&mut entry, "depth", call["depth"].clone());
    }
    if call["resolutionStatus"] != "resolved_static" {
        put(&mut entry, "status", call["resolutionStatus"].clone());
    }
    for (short, full) in [("viaClosure", "viaClosure"), ("viaOverride", "viaOverride"), ("viaOpsStruct", "via_ops_struct"), ("opsField", "ops_field")] {
        put(&mut entry, short, call[full].clone());
    }
    (symbol["location"]["file"].clone(), Value::Object(entry))
}

fn open_site(site: &Value) -> (Value, Value) {
    let mut entry = Map::new();
    put(&mut entry, "line", site["line"].clone());
    put(&mut entry, "in", site["symbol"].clone());
    put(&mut entry, "callee", site["callee"].clone());
    put(&mut entry, "evidence", site["candidateEvidence"].clone());
    put(&mut entry, "candidateFor", site["candidate_for"].clone());
    put(&mut entry, "receiverClass", site["receiverClass"].clone());
    (site["path"].clone(), Value::Object(entry))
}

/// The short form of `full`, the answer of `get_callers` (`relation` `callers`) or `get_callees` (`callees`).
pub(crate) fn compact(full: &Value, relation: &str) -> Value {
    let list = |key: &str| full[key].as_array().cloned().unwrap_or_default();
    let mut out = Map::new();
    for key in ["symbol_name", "status", "complete", "returned", "hasMore", "unresolved_count", "unresolved_returned",
        "unresolved_offset", "unresolved_next_offset", "diagnostics", "used_fallback", "fallback_message", "message"] {
        put(&mut out, key, full[key].clone());
    }
    if let Some(counts) = full["counts"].as_object() {
        out.insert("counts".into(), counts.iter().filter(|(key, _)| *key != "dedup").map(|(k, v)| (k.clone(), v.clone())).collect());
    }
    // the classes of the open calls that have any
    let classes: Map<String, Value> = full["unresolved_breakdown"].as_object().into_iter().flatten()
        .filter(|(_, count)| count.as_u64().is_some_and(|n| n > 0)).map(|(k, v)| (k.clone(), v.clone())).collect();
    if !classes.is_empty() {
        out.insert("unresolved_breakdown".into(), classes.into());
    }
    out.insert(format!("{relation}ByFile"), by_file(list(relation).iter().map(function), "functions").into());
    put(&mut out, "nameVariantsByFile", by_file(list("name_variant_candidates").iter().map(function), "functions").into());
    put(&mut out, "unresolvedByFile", by_file(list("unresolved_call_sites").iter().map(open_site), "sites").into());
    Value::Object(out)
}

/// where the answer comes from, without what the index status already says.
pub(crate) fn provenance(full: &Value) -> Value {
    let mut out = Map::new();
    for key in ["version", "source", "repositoryId", "servedGeneration", "sourceCommit", "sourceCommits", "freshness", "revisionComparison"] {
        put(&mut out, key, full[key].clone());
    }
    Value::Object(out)
}

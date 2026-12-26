// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! / D1: reserve identities, then admit complete evidence units.
use super::*;

const SECTIONS: [&str; 12] = [
    "symbols",
    "seeds",
    "ambiguities",
    "paths",
    "relations",
    "dependencies",
    "tests",
    "impact",
    "impactCandidates",
    "impactFiles",
    "unresolvedCallSites",
    "files",
];

// sections exist only when the request asked for impact: an absent section stays absent
// (no bytes), so responses without impact keep the margins.
fn absent(value: &Value, section: &str) -> bool {
    ["impactCandidates", "impactFiles"].contains(&section) && value.get(section).is_none_or(Value::is_null)
}

// every omission says which request limit recovers it, or false.
// Annotated only when the exact wrapper still fits: the mapping is static and published in the
// tool description, so a tight maxBytes never loses core evidence for it.
fn recovery_limits(value: &Value) -> Value {
    let mut limits = value["evidenceProvenance"]["limits"].clone();
    if let Some(map) = limits.as_object_mut() {
        for key in ["maxBytes", "maxDepth", "maxNodes"] {
            if let Some(v) = value["budget"].get(key) {
                map.insert(key.into(), v.clone());
            }
        }
    }
    limits
}

fn annotate_recovery(value: &mut Value) {
    let limits = recovery_limits(value);
    for entry in value["omissions"].as_array_mut().into_iter().flatten() {
        let reason = entry["reason"].as_str().unwrap_or("").to_owned();
        entry["recoverable"] = crate::domain::evidence::recovery(&reason, &limits);
    }
}

// Adds the recovery annotation when the exact wrapper keeps the same margin as assembly.
fn try_annotate(value: &mut Value, maximum: usize) {
    let mut annotated = value.clone();
    annotate_recovery(&mut annotated);
    finalize_bytes(&mut annotated);
    if wrapped_bytes(&annotated).saturating_add(32) <= maximum {
        *value = annotated;
    }
}

// entries of the impact sections actually returned (counts stay traversal-scoped).
fn impact_returned(value: &mut Value) {
    if value["impactSummary"].is_object() {
        let length = |section: &str| value[section].as_array().map_or(0, Vec::len);
        let returned = json!({"impact":length("impact"),"impactCandidates":length("impactCandidates"),"impactFiles":length("impactFiles")});
        value["impactSummary"]["returned"] = returned;
    }
}

fn compact_text(value: &mut Value) -> bool {
    let Some(text) = value.as_str() else {
        return false;
    };
    if text.len() <= 96 {
        return false;
    }
    let abbreviated: String = text.chars().take(48).collect();
    *value = json!(format!("{abbreviated}…"));
    true
}

fn compact_symbol(original: &Value) -> Value {
    let mut symbol = original.clone();
    if let Some(fields) = symbol["symbol"].as_object_mut() {
        fields.retain(|k, _| ["name", "kind", "location"].contains(&k.as_str()));
    }
    let digest = format!("{:x}", Sha256::digest(original.to_string().as_bytes()));
    let mut abbreviated = false;
    for key in ["path", "qualifiedName"] {
        abbreviated |= compact_text(&mut symbol[key]);
    }
    if symbol["symbol"].is_object() {
        abbreviated |= compact_text(&mut symbol["symbol"]["name"]);
        abbreviated |= compact_text(&mut symbol["symbol"]["location"]["file"]);
    }
    if abbreviated {
        symbol["identityAbbreviated"] = json!(true);
        symbol["identityDigest"] = json!(digest);
    }
    symbol
}

// smallest selectable identity. The symbol scope (repositoryId,
// generation) is the per-symbol isolation proof and is always kept; nothing is invented.
fn minimal_symbol(original: &Value, _provenance: &Value) -> Value {
    let mut symbol = json!({"nodeId": original["nodeId"]});
    for key in ["repositoryId", "generation", "qualifiedName", "path"] {
        if !original[key].is_null() {
            symbol[key] = original[key].clone();
        }
    }
    if let Some(fields) = original["symbol"].as_object() {
        let mut inner = serde_json::Map::new();
        for key in ["name", "kind"] {
            if let Some(v) = fields.get(key) {
                inner.insert(key.into(), v.clone());
            }
        }
        if let Some(location) = fields.get("location").and_then(Value::as_object) {
            let mut kept = serde_json::Map::new();
            for key in ["line", "end_line"] {
                if let Some(v) = location.get(key) {
                    kept.insert(key.into(), v.clone());
                }
            }
            if let Some(file) = location.get("file").filter(|f| **f != original["path"]) {
                kept.insert("file".into(), file.clone());
            }
            inner.insert("location".into(), Value::Object(kept));
        }
        symbol["symbol"] = Value::Object(inner);
    }
    let mut abbreviated = false;
    for key in ["path", "qualifiedName"] {
        if let Some(text) = symbol.get_mut(key) {
            abbreviated |= compact_text(text);
        }
    }
    if let Some(name) = symbol.pointer_mut("/symbol/name") {
        abbreviated |= compact_text(name);
    }
    if let Some(file) = symbol.pointer_mut("/symbol/location/file") {
        abbreviated |= compact_text(file);
    }
    if abbreviated {
        symbol["identityAbbreviated"] = json!(true);
        symbol["identityDigest"] = json!(format!("{:x}", Sha256::digest(original.to_string().as_bytes())));
    }
    symbol["identityTier"] = json!("minimal");
    symbol
}

// MCP text escaping is additive: serialize each unit once, rather than the whole
// growing response. An array comma occupies one byte inside the wrapper string.
fn cost(unit: &Value) -> usize {
    serde_json::to_vec(&unit.to_string()).unwrap().len() - 2
}

fn edge_key(edge: &Value) -> String {
    edge.get("edgeId")
        .map_or_else(|| edge.to_string(), Value::to_string)
}

// Largest maxBytes accepted by codegraph_explore.
const MAX_BYTES: usize = 131072;

fn apply_omissions(
    value: &mut Value,
    omitted: &std::collections::BTreeMap<String, Option<u64>>,
    required: Option<usize>,
    full: Option<usize>,
) {
    if !omitted.is_empty() {
        value["status"] = json!("partial");
        value["completeness"] = json!("partial");
        value["partialReasons"] = json!(omitted.keys().collect::<Vec<_>>());
        value["omissions"] = json!(omitted
            .iter()
            .map(|(reason, count)| {
                let mut entry = json!({"reason":reason,"count":count});
                if reason == "budget" {
                    // a retry with this maxBytes admits the first omitted core unit.
                    if let Some(bytes) = required {
                        entry["requiredBytes"] = json!(bytes);
                    }
                    // D6: a retry on the same servedGeneration with this maxBytes loses nothing.
                    if let Some(bytes) = full {
                        entry["fullBytes"] = json!(bytes);
                        entry["fullBytesWithinLimit"] = json!(bytes <= MAX_BYTES);
                    }
                }
                entry
            })
            .collect::<Vec<_>>());
    }
    let count = omitted
        .values()
        .try_fold(0u64, |sum, n| n.map(|n| sum.saturating_add(n)));
    value["omissionSummary"] = json!({"reasonCount":omitted.len(),"count":count});
}

pub(super) fn budget(value: &mut Value, maximum: usize) {
    budget_with_policy(value, maximum, false);
}

// strict never shortens or drops evidence: complete answer, or the envelope
// with requiredBytes = fullBytes and no evidence at all.
pub(super) fn budget_with_policy(value: &mut Value, maximum: usize, strict: bool) {
    if !strict {
        assemble(value, maximum);
        return;
    }
    value["budget"]["budgetPolicy"] = json!("strict");
    let original = value.clone();
    let full = assemble(value, maximum);
    let symbols: HashMap<u64, &Value> = original["symbols"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["nodeId"].as_u64().map(|id| (id, s)))
        .collect();
    let lossless = !value["omissions"].as_array().into_iter().flatten().any(|o| o["reason"] == "budget")
        && value["symbols"].as_array().into_iter().flatten().all(|s| {
            s["nodeId"].as_u64().and_then(|id| symbols.get(&id)).is_some_and(|o| *o == s)
        });
    if lossless {
        return;
    }
    let selection = value["selectionStatus"].clone();
    let mut envelope = original;
    for section in SECTIONS {
        if !absent(&envelope, section) {
            envelope[section] = json!([]);
        }
    }
    assemble(&mut envelope, maximum);
    let mut omitted = std::collections::BTreeMap::new();
    for item in envelope["omissions"].as_array().into_iter().flatten() {
        omitted.insert(item["reason"].as_str().unwrap_or("unknown").to_owned(), item["count"].as_u64());
    }
    omitted.insert("budget".into(), None);
    envelope["selectionStatus"] = selection;
    impact_returned(&mut envelope);
    apply_omissions(&mut envelope, &omitted, Some(full), Some(full));
    finalize_bytes(&mut envelope);
    try_annotate(&mut envelope, maximum);
    *value = envelope;
}

// Returns fullBytes: a maxBytes at which the same input is assembled without budget loss.
fn assemble(value: &mut Value, maximum: usize) -> usize {
    let selection = if !value["ambiguities"].as_array().is_none_or(Vec::is_empty) {
        "ambiguous"
    } else if !value["seeds"].as_array().is_none_or(Vec::is_empty) {
        "matched"
    } else if !value["omissions"].as_array().is_none_or(Vec::is_empty) {
        "incomplete"
    } else {
        "no_match"
    };
    value["selectionStatus"] = json!(selection);
    value["completeness"] = json!("complete");
    value["partialReasons"] = json!([]);
    if value["capabilities"].is_object() {
        value["capabilities"]["codegraphExploreReliability"] = json!(1);
    }
    if let Some(provenance) = value["provenance"].as_object_mut() {
        let original = serde_json::to_vec(provenance).unwrap();
        let mut abbreviated = false;
        for (key, entry) in provenance.iter_mut() {
            if ["repositoryId", "servedGeneration"].contains(&key.as_str()) {
                continue;
            }
            if entry.as_str().is_some_and(|s| s.len() > 256) {
                abbreviated |= compact_text(entry);
            }
        }
        if abbreviated {
            provenance.insert("provenanceAbbreviated".into(), json!(true));
            provenance.insert(
                "provenanceDigest".into(),
                json!(format!("{:x}", Sha256::digest(original))),
            );
        }
    }
    let provenance = value["provenance"].clone();
    // First omitted core unit (seed or flow bundle): maxBytes that admits it on retry.
    let mut required: Option<usize> = None;
    let mut originals = HashMap::new();
    let mut missing = HashSet::new();
    for section in SECTIONS {
        if absent(value, section) {
            missing.insert(section);
            if let Some(map) = value.as_object_mut() {
                map.remove(section);
            }
            originals.insert(section, json!([]));
            continue;
        }
        originals.insert(section, std::mem::replace(&mut value[section], json!([])));
    }
    // Aggregate existing omissions by reason, keeping unknown counts unknown.
    let mut omitted: std::collections::BTreeMap<String, Option<u64>> =
        std::collections::BTreeMap::new();
    for item in value["omissions"].as_array().into_iter().flatten() {
        let reason = item["reason"].as_str().unwrap_or("unknown").to_owned();
        let n = item["count"].as_u64();
        omitted
            .entry(reason)
            .and_modify(|v| *v = v.zip(n).map(|(a, b)| a.saturating_add(b)))
            .or_insert(n);
    }
    value["omissions"] = json!([]);
    // Reserve the actual diagnostic envelope before admitting evidence units.
    value["omissionSummary"] = json!({"reasonCount":0,"count":0});
    let mut reserved = value.clone();
    let mut reasons: Vec<_> = omitted.keys().cloned().collect();
    for reason in ["budget", "unproven_path"] {
        if !reasons.iter().any(|r| r == reason) {
            reasons.push(reason.to_owned());
        }
    }
    reserved["status"] = json!("partial");
    reserved["completeness"] = json!("partial");
    reserved["partialReasons"] = json!(reasons);
    reserved["omissions"] = json!(reasons
        .iter()
        .map(|r| if r == "budget" {
            json!({"reason":r,"count":u64::MAX,"requiredBytes":u64::MAX,"fullBytes":u64::MAX,"fullBytesWithinLimit":false})
        } else {
            json!({"reason":r,"count":u64::MAX})
        })
        .collect::<Vec<_>>());
    reserved["omissionSummary"] = json!({"reasonCount":reasons.len(),"count":u64::MAX});
    finalize_bytes(&mut reserved);
    let mut used = wrapped_bytes(value);
    let reserve = wrapped_bytes(&reserved).saturating_sub(used) + 128;
    let ceiling = maximum.saturating_sub(reserve);
    // D6: every candidate unit with its original identity, plus the same reserve and a
    // margin for maxBytes/timing digits, fits under the retry ceiling.
    let mut complete = value.clone();
    for section in SECTIONS {
        if !missing.contains(section) {
            complete[section] = originals[section].clone();
        }
    }
    let full_bytes = wrapped_bytes(&complete) + reserve + 32;
    let symbols: HashMap<u64, &Value> = originals["symbols"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["nodeId"].as_u64().map(|id| (id, s)))
        .collect();
    let mut retained = HashSet::new();
    let mut accepted_edges = HashSet::new();
    let mut accepted_paths = HashSet::new();
    let units =
        |section: &str, additions: Vec<Value>, used: &mut usize, value: &mut Value| -> bool {
            let array = value[section].as_array_mut().unwrap();
            let size: usize = additions
                .iter()
                .enumerate()
                .map(|(i, v)| cost(v) + usize::from(!array.is_empty() || i > 0))
                .sum();
            if *used + size > ceiling {
                return false;
            }
            *used += size;
            array.extend(additions);
            true
        };
    // Explicit targets/seed identities are admitted first, in selection order.
    // Bytes a retry needs to restore seeds admitted below their compact identity.
    let mut seed_deficit = 0;
    for section in ["seeds", "ambiguities"] {
        for item in originals[section].as_array().into_iter().flatten() {
            let Some(id) = item["nodeId"].as_u64() else {
                continue;
            };
            let identity = symbols.get(&id).map(|s| compact_symbol(s));
            let extra = identity
                .as_ref()
                .filter(|_| !retained.contains(&id))
                .map_or(0, |s| cost(s) + usize::from(!retained.is_empty()));
            // a seed that does not fit compact enters with its minimal identity.
            let minimal = symbols
                .get(&id)
                .filter(|_| !retained.contains(&id))
                .map(|s| minimal_symbol(s, &provenance));
            let minimal_extra = minimal
                .as_ref()
                .map_or(0, |s| cost(s) + usize::from(!retained.is_empty()));
            if used + extra + cost(item) + 1 <= ceiling {
                if let Some(s) = identity.filter(|_| !retained.contains(&id)) {
                    units("symbols", vec![s], &mut used, value);
                    retained.insert(id);
                }
                units(section, vec![item.clone()], &mut used, value);
            } else if minimal.is_some() && used + minimal_extra + cost(item) + 1 <= ceiling {
                seed_deficit += extra - minimal_extra;
                units("symbols", vec![minimal.unwrap()], &mut used, value);
                retained.insert(id);
                units(section, vec![item.clone()], &mut used, value);
            } else {
                required.get_or_insert(used + seed_deficit + extra + cost(item) + 1 + reserve);
                omitted
                    .entry("budget".into())
                    .and_modify(|n| *n = n.map(|v| v + 1))
                    .or_insert(Some(1));
            }
        }
    }
    // Flow paths are atomic: every node and exact typed edge fits or none enter.
    for path in originals["paths"].as_array().into_iter().flatten() {
        let Some(ids) = path["nodeIds"].as_array() else {
            continue;
        };
        let path_key = json!([path["nodeIds"], path["edgeIds"]]).to_string();
        if accepted_paths.contains(&path_key) {
            continue;
        }
        let mut edges = Vec::new();
        let valid = ids.windows(2).enumerate().all(|(i, pair)| {
            let expected_id = path["edgeIds"].get(i);
            let edge = originals["relations"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|e| {
                    e["source"] == pair[0]
                        && e["target"] == pair[1]
                        && e["type"] == "Calls"
                        && expected_id.is_none_or(|id| e["edgeId"] == *id)
                });
            if let Some(edge) = edge {
                if !accepted_edges.contains(&edge_key(edge))
                    && !edges.iter().any(|e| edge_key(e) == edge_key(edge))
                {
                    edges.push(edge.clone());
                }
                true
            } else {
                false
            }
        });
        let missing: Vec<_> = ids
            .iter()
            .filter_map(Value::as_u64)
            .filter(|id| !retained.contains(id))
            .collect();
        if !valid || missing.iter().any(|id| !symbols.contains_key(id)) {
            omitted.insert("unproven_path".into(), None);
            continue;
        }
        let new_symbols: Vec<_> = missing
            .iter()
            .map(|id| compact_symbol(symbols[id]))
            .collect();
        let added_cost: usize = new_symbols
            .iter()
            .chain(edges.iter())
            .chain(std::iter::once(path))
            .map(|v| cost(v) + 1)
            .sum();
        if used + added_cost > ceiling {
            // A pessimistic envelope reserve must not erase an otherwise fitting flow.
            // At most five bounded path bundles need this exact check.
            let mut trial = value.clone();
            trial["symbols"]
                .as_array_mut()
                .unwrap()
                .extend(new_symbols.clone());
            trial["relations"]
                .as_array_mut()
                .unwrap()
                .extend(edges.clone());
            trial["paths"].as_array_mut().unwrap().push(path.clone());
            let mut trial_omitted = omitted.clone();
            trial_omitted.insert("budget".into(), None);
            // Invalid input paths can add another omission later in this pass.
            let unproven =
                originals["paths"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|p| {
                        p["nodeIds"].as_array().is_none_or(|nodes| {
                            nodes
                                .iter()
                                .any(|id| id.as_u64().is_none_or(|id| !symbols.contains_key(&id)))
                                || nodes.windows(2).enumerate().any(|(i, pair)| {
                                    !originals["relations"].as_array().into_iter().flatten().any(
                                        |e| {
                                            e["source"] == pair[0]
                                                && e["target"] == pair[1]
                                                && e["type"] == "Calls"
                                                && p["edgeIds"]
                                                    .get(i)
                                                    .is_none_or(|id| e["edgeId"] == *id)
                                        },
                                    )
                                })
                        })
                    });
            if unproven {
                trial_omitted.insert("unproven_path".into(), None);
            }
            apply_omissions(&mut trial, &trial_omitted, required, Some(full_bytes));
            if trial["stageStats"].is_object() {
                trial["stageStats"]["assemble"]["returnedSymbols"] =
                    json!(trial["symbols"].as_array().unwrap().len());
            }
            finalize_bytes(&mut trial);
            // Final timing fields may grow by a few digits after assembly.
            if wrapped_bytes(&trial).saturating_add(32) > maximum {
                // shorten admitted and new identities before giving up the proof.
                let mut shortened = trial.clone();
                for symbol in shortened["symbols"].as_array_mut().unwrap() {
                    if let Some(original) = symbol["nodeId"].as_u64().and_then(|id| symbols.get(&id)) {
                        *symbol = minimal_symbol(original, &provenance);
                    }
                }
                finalize_bytes(&mut shortened);
                let bytes = wrapped_bytes(&shortened).saturating_add(32);
                if bytes > maximum {
                    // Headroom for the requiredBytes field this omission will carry.
                    required.get_or_insert(bytes + 32);
                    omitted.insert("budget".into(), None);
                    continue;
                }
                trial = shortened;
            }
            omitted = trial_omitted;
            *value = trial;
            used = wrapped_bytes(value);
            retained.extend(missing);
            for edge in &edges {
                accepted_edges.insert(edge_key(edge));
            }
            accepted_paths.insert(path_key);
            continue;
        }
        units("symbols", new_symbols, &mut used, value);
        retained.extend(missing);
        for e in &edges {
            accepted_edges.insert(edge_key(e));
        }
        units("relations", edges, &mut used, value);
        units("paths", vec![path.clone()], &mut used, value);
        accepted_paths.insert(path_key);
    }
    // the impact core before secondary context. Direct dependents first, then
    // transitive, each an atomic bundle: identities of its path, the exact relation of every
    // hop (edgePath) and the entry. A bundle that does not fit waits for the last pass, where
    // it is omitted with the budget reason as before.
    let mut admitted_impact = HashSet::new();
    for class in ["direct", "transitive"] {
        for (position, original) in originals["impact"].as_array().into_iter().flatten().enumerate() {
            if original["classification"] != class {
                continue;
            }
            let Some(ids) = original["path"].as_array() else {
                continue;
            };
            let mut edges = Vec::new();
            let valid = ids.windows(2).enumerate().all(|(i, pair)| {
                let expected_id = original["edgePath"].get(i);
                let edge = originals["relations"].as_array().into_iter().flatten().find(|e| {
                    e["source"] == pair[0] && e["target"] == pair[1] && expected_id.is_none_or(|id| e["edgeId"] == *id)
                });
                if let Some(edge) = edge {
                    if !accepted_edges.contains(&edge_key(edge)) && !edges.iter().any(|e| edge_key(e) == edge_key(edge)) {
                        edges.push(edge.clone());
                    }
                    true
                } else {
                    false
                }
            });
            let missing: Vec<u64> = ids
                .iter()
                .filter_map(Value::as_u64)
                .filter(|id| !retained.contains(id))
                .collect();
            if !valid || ids.is_empty() || missing.iter().any(|id| !symbols.contains_key(id)) {
                continue;
            }
            let new_symbols: Vec<Value> = missing.iter().map(|id| compact_symbol(symbols[id])).collect();
            // alternate paths are kept whole here (pessimistic cost) and trimmed to the relations
            // actually admitted once every section is assembled
            let item = original.clone();
            let added_cost: usize = new_symbols
                .iter()
                .chain(edges.iter())
                .chain(std::iter::once(&item))
                .map(|v| cost(v) + 1)
                .sum();
            if used + added_cost > ceiling {
                continue;
            }
            units("symbols", new_symbols, &mut used, value);
            retained.extend(missing);
            for edge in &edges {
                accepted_edges.insert(edge_key(edge));
            }
            units("relations", edges, &mut used, value);
            units("impact", vec![item], &mut used, value);
            admitted_impact.insert(position);
        }
    }
    // core identities climb back to compact, in admission order, whenever the
    // exact wrapper (with pessimistic final omissions) still fits.
    let mut pessimistic = omitted.clone();
    for reason in ["budget", "unproven_path"] {
        pessimistic.entry(reason.into()).or_insert(None);
    }
    for index in 0..value["symbols"].as_array().unwrap().len() {
        if value["symbols"][index]["identityTier"] != "minimal" {
            continue;
        }
        let Some(original) = value["symbols"][index]["nodeId"].as_u64().and_then(|id| symbols.get(&id)) else {
            continue;
        };
        let mut trial = value.clone();
        trial["symbols"][index] = compact_symbol(original);
        apply_omissions(&mut trial, &pessimistic, required, Some(full_bytes));
        finalize_bytes(&mut trial);
        if wrapped_bytes(&trial).saturating_add(32) <= maximum {
            value["symbols"][index] = trial["symbols"][index].take();
            used = wrapped_bytes(value);
        }
    }
    for symbol in originals["symbols"].as_array().into_iter().flatten() {
        let Some(id) = symbol["nodeId"].as_u64() else {
            continue;
        };
        if retained.contains(&id) {
            continue;
        }
        if units("symbols", vec![compact_symbol(symbol)], &mut used, value) {
            retained.insert(id);
        } else {
            omitted.insert("budget".into(), None);
        }
    }
    for section in [
        "relations",
        "dependencies",
        "tests",
        "impact",
        "impactCandidates",
        "impactFiles",
        "unresolvedCallSites",
        "files",
    ] {
        for (position, original) in originals[section].as_array().into_iter().flatten().enumerate() {
            if section == "relations" && accepted_edges.contains(&edge_key(original)) {
                continue;
            }
            if section == "impact" && admitted_impact.contains(&position) {
                continue;
            }
            let mut owned = None;
            if section == "impact" {
                // alternate paths enter only with every edge they name.
                if let Some(alternates) = original["alternatePaths"].as_array() {
                    let admitted: HashSet<String> =
                        value["relations"].as_array().unwrap().iter().map(edge_key).collect();
                    let kept: Vec<Value> = alternates
                        .iter()
                        .filter(|p| {
                            p["edgePath"].as_array().is_some_and(|edges| {
                                edges.iter().all(|e| admitted.contains(&e.to_string()))
                            })
                        })
                        .cloned()
                        .collect();
                    if kept.len() != alternates.len() {
                        let mut item = original.clone();
                        item["alternatePaths"] = json!(kept);
                        owned = Some(item);
                    }
                }
            }
            let item = owned.as_ref().unwrap_or(original);
            let backed = if section == "relations" {
                ["source", "target"]
                    .iter()
                    .all(|k| item[*k].as_u64().is_some_and(|id| retained.contains(&id)))
            } else if section == "files" || section == "impactFiles" {
                true
            } else if section == "impactCandidates" {
                item["target"].as_u64().is_some_and(|id| retained.contains(&id))
            } else {
                item["nodeId"]
                    .as_u64()
                    .is_some_and(|id| retained.contains(&id))
            };
            let path_backed = item["path"].as_array().is_none_or(|ids| {
                ids.windows(2).all(|p| {
                    value["relations"].as_array().unwrap().iter().any(|e| {
                        e["source"] == p[0]
                            && e["target"] == p[1]
                            && (section != "tests" || e["type"] == "Calls")
                    })
                })
            });
            if backed && path_backed && units(section, vec![item.clone()], &mut used, value) {
                if section == "relations" {
                    accepted_edges.insert(edge_key(item));
                }
                continue;
            }
            omitted.insert("budget".into(), None);
        }
    }
    // Enrich admitted identities only after the useful core and its evidence fit.
    for symbol in value["symbols"].as_array_mut().unwrap() {
        let Some(original) = symbol["nodeId"].as_u64().and_then(|id| symbols.get(&id)) else {
            continue;
        };
        let old = cost(symbol);
        let new = cost(original);
        if used.saturating_sub(old) + new <= ceiling {
            used = used.saturating_sub(old) + new;
            *symbol = (*original).clone();
        } else {
            // a minimal identity still takes the compact step when it fits.
            if symbol["identityTier"] == "minimal" {
                let compact = compact_symbol(original);
                if used.saturating_sub(old) + cost(&compact) <= ceiling {
                    used = used.saturating_sub(old) + cost(&compact);
                    *symbol = compact;
                }
            }
            omitted.insert("budget".into(), None);
        }
    }
    // alternate paths of core entries keep only paths whose every edge entered.
    if !admitted_impact.is_empty() {
        let admitted: HashSet<String> = value["relations"].as_array().unwrap().iter().map(edge_key).collect();
        for item in value["impact"].as_array_mut().unwrap() {
            if let Some(alternates) = item["alternatePaths"].as_array_mut() {
                alternates.retain(|p| {
                    p["edgePath"].as_array().is_some_and(|edges| edges.iter().all(|e| admitted.contains(&e.to_string())))
                });
            }
        }
    }
    // admission priority never changes the output order of the input.
    if !admitted_impact.is_empty() {
        for (section, key) in [("symbols", "nodeId"), ("relations", ""), ("impact", "nodeId")] {
            let mut order: HashMap<String, usize> = HashMap::new();
            for (i, v) in originals[section].as_array().into_iter().flatten().enumerate() {
                order.entry(if key.is_empty() { edge_key(v) } else { v[key].to_string() }).or_insert(i);
            }
            if let Some(array) = value[section].as_array_mut() {
                array.sort_by_key(|v| {
                    order
                        .get(&if key.is_empty() { edge_key(v) } else { v[key].to_string() })
                        .copied()
                        .unwrap_or(usize::MAX)
                });
            }
        }
    }
    impact_returned(value);
    apply_omissions(value, &omitted, required, Some(full_bytes));
    finalize_bytes(value);
    // The hint never costs the cap: drop it rather than exceed maxBytes.
    if required.is_some() && wrapped_bytes(value).saturating_add(32) > maximum {
        apply_omissions(value, &omitted, None, Some(full_bytes));
        finalize_bytes(value);
    }
    try_annotate(value, maximum);
    full_bytes
}

pub(super) fn finalize_bytes(value: &mut Value) {
    let mut section_total = 0;
    let report = value["stageStats"].is_object();
    if report {
        let mut sizes = serde_json::Map::new();
        for section in SECTIONS {
            if absent(value, section) {
                continue;
            }
            let bytes = cost(&value[section]).saturating_sub(2);
            section_total += bytes;
            sizes.insert(section.to_owned(), json!(bytes));
        }
        value["budget"]["bytesBySection"] = Value::Object(sizes);
    }
    loop {
        let size = wrapped_bytes(value);
        let envelope = size.saturating_sub(section_total);
        if value["budget"]["bytesUsed"] == json!(size)
            && (!report || value["budget"]["envelopeBytes"] == json!(envelope))
        {
            break;
        }
        value["budget"]["bytesUsed"] = json!(size);
        if report {
            value["budget"]["envelopeBytes"] = json!(envelope);
        }
    }
}

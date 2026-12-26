// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! `this.n()` on a constructor
//! prototype decided with the facts of the whole repository. Each JS/TS file records how it writes `X.prototype`
//! (`typescript_prototype_facts`, codegraph-typescript) and each caller the `this.n()` sites the file-local rules
//! decided or left open on a prototype (`typescript_prototype_sites`). A name `X` denotes the
//! constructor declared once in its file or, when imported, the declaration its original binding resolves to
//!. The pass:
//! - adds `Extends` C→P for `util.inherits(C, P)`, `Object.setPrototypeOf(C.prototype, P.prototype)`,
//!   `C.prototype = Object.create(P.prototype)` (`javascript_prototype_inherits_v1`, rebuilt on every pass);
//! - keeps or adds the `typescript_prototype_this_v1` edge of a site only when the prototype of the constructor is
//!   closed in every file, `n` is written once in the whole repository (zero times for an own property) and no
//!   descendant (those forms and ES `extends`) writes or declares `n`; otherwise the site is unresolved with
//!   `prototypeBlocked` (`open_prototype`, `written_elsewhere`, `subclass_override`).
//!
//! a `this.n()` whose constructor writes no `n` resolves on the proven base chain,
//! one level at a time (at most 8), under the same closure conditions; an unknown, ambiguous or dynamic base (or a
//! chain cut by an object literal) leaves it unresolved (`unproven_base`). A dynamic chain also drops the `Extends`.
//!
//! Every decision is recomputed from the recorded facts, so the pass is idempotent and follows partial reindexing.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};

const RESOLVER: &str = "typescript_prototype_this_v1";
const INHERITS: &str = "javascript_prototype_inherits_v1";

type Key = (String, String);

#[derive(Default)]
struct OwnerFacts {
    members: HashMap<String, u64>,
    closed: bool,
    wholes: u64,
}

#[derive(Default)]
struct FileFacts {
    owners: HashMap<String, (OwnerFacts, usize)>,
    declared: HashSet<String>,
    heritage: Vec<(String, String, usize)>,
    classes: HashMap<String, Vec<String>>,
    this_members: HashSet<String>,
    /// names with an unprovable chain, names whose prototype is an object literal.
    dynamic: HashSet<String>,
    literals: HashSet<String>,
}

fn parse_facts(raw: &str) -> FileFacts {
    let Ok(v) = serde_json::from_str::<Value>(raw) else { return FileFacts::default() };
    let mut facts = FileFacts::default();
    for (owner, o) in v["owners"].as_object().into_iter().flatten() {
        let mut f = OwnerFacts {
            closed: o["closed"].as_bool().unwrap_or(false),
            wholes: o["wholes"].as_u64().unwrap_or(0),
            ..Default::default()
        };
        for (m, c) in o["members"].as_object().into_iter().flatten() {
            f.members.insert(m.clone(), c.as_u64().unwrap_or(0));
        }
        facts.owners.insert(owner.clone(), (f, o["at"].as_u64().unwrap_or(0) as usize));
    }
    facts.declared = v["declared"].as_array().into_iter().flatten().filter_map(|d| d.as_str().map(str::to_owned)).collect();
    for h in v["heritage"].as_array().into_iter().flatten() {
        if let (Some(c), Some(p), Some(at)) = (h[0].as_str(), h[1].as_str(), h[2].as_u64()) {
            facts.heritage.push((c.to_owned(), p.to_owned(), at as usize));
        }
    }
    for (class, methods) in v["classes"].as_object().into_iter().flatten() {
        let methods = methods.as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_owned)).collect();
        facts.classes.insert(class.clone(), methods);
    }
    facts.this_members = v["thisMembers"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_owned)).collect();
    facts.dynamic = v["dynamic"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_owned)).collect();
    facts.literals = v["literals"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_owned)).collect();
    facts
}

/// The unresolved site list of a node with `site` added (when absent) or removed.
fn with_site(props: &PropertyMap, site: Option<&Value>, id: &str) -> Option<PropertyMap> {
    let mut sites: Vec<Value> = props.get_string("unresolved_call_sites").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
    let present = sites.iter().position(|s| s["callSiteId"].as_str() == Some(id));
    match (site, present) {
        (Some(site), Some(index)) if sites[index] == *site => return None,
        (Some(site), Some(index)) => sites[index] = site.clone(),
        (Some(site), None) => sites.push(site.clone()),
        (None, Some(index)) => {
            sites.remove(index);
        }
        (None, None) => return None,
    }
    let names: Vec<String> = sites.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
    Some(
        props
            .clone()
            .with("unresolved_call_sites", serde_json::to_string(&sites).unwrap_or_default())
            .with("unresolved_count", sites.len() as i64)
            .with("unresolved_calls", names),
    )
}

pub(super) fn resolve(graph: &mut CodeGraph, bindings: &mut codegraph_typescript::ModuleBindingIndex) {
    // facts per file
    let mut files: HashMap<String, FileFacts> = HashMap::new();
    for (_, node) in graph.iter_nodes() {
        if node.node_type != NodeType::CodeFile {
            continue;
        }
        if let (Some(path), Some(raw)) = (node.properties.get_string("path"), node.properties.get_string("typescript_prototype_facts")) {
            files.insert(path.to_owned(), parse_facts(raw));
        }
    }
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Extends && e.properties.get_string("resolver") == Some(INHERITS))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    if files.is_empty() {
        return;
    }
    // The constructor (or class) a name of a file denotes at a position.
    let mut keys: HashMap<(String, String, usize), Option<Key>> = HashMap::new();
    let mut key = |graph: &CodeGraph, path: &str, name: &str, at: usize| -> Option<Key> {
        let cache = (path.to_owned(), name.to_owned(), at);
        if let Some(k) = keys.get(&cache) {
            return k.clone();
        }
        let local = files.get(path).is_some_and(|f| f.declared.contains(name));
        let k = if local {
            Some((path.to_owned(), name.to_owned()))
        } else {
            bindings.resolve_at(path, name, Some(at)).and_then(|id| graph.get_node(id).ok()).and_then(|n| {
                matches!(n.node_type, NodeType::Function | NodeType::Class).then(|| {
                    (n.properties.get_string("path").unwrap_or("").to_owned(), n.properties.get_string("name").unwrap_or("").to_owned())
                })
            })
        };
        keys.insert(cache, k.clone());
        k
    };
    // repository facts per constructor
    let mut members: HashMap<Key, HashMap<String, u64>> = HashMap::new();
    let mut open: HashSet<Key> = HashSet::new();
    let mut writers: HashMap<Key, Vec<(String, String)>> = HashMap::new();
    let mut children: HashMap<Key, Vec<Key>> = HashMap::new();
    let mut inherits: Vec<(Key, Key)> = Vec::new();
    // the parents of each identity (None: unknown), dynamic and literal chains
    let mut parents: HashMap<Key, Vec<Option<Key>>> = HashMap::new();
    let mut dynamic: HashSet<Key> = HashSet::new();
    let mut literals: HashSet<Key> = HashSet::new();
    // A name whose constructor stays unknown (global, `var` require, external module) is kept under the pseudo key
    // (file, name) and counts, conservatively, as a possible alias of every constructor of that name: it may block
    // an edge, never make one.
    let mut unknown: HashMap<String, Vec<Key>> = HashMap::new();
    let mut paths: Vec<String> = files.keys().cloned().collect();
    paths.sort();
    for path in &paths {
        let facts = &files[path];
        let mut owners: Vec<(&String, &(OwnerFacts, usize))> = facts.owners.iter().collect();
        owners.sort_by_key(|(name, _)| name.as_str());
        for (owner, (f, at)) in owners {
            let (k, known) = match key(graph, path, owner, *at) {
                Some(k) => (k, true),
                None => ((path.clone(), owner.clone()), false),
            };
            if !known {
                unknown.entry(owner.clone()).or_default().push(k.clone());
            }
            if !f.closed || (f.wholes > 0 && *path != k.0) {
                open.insert(k.clone());
            }
            let entry = members.entry(k.clone()).or_default();
            for (m, c) in &f.members {
                *entry.entry(m.clone()).or_default() += c;
            }
            writers.entry(k).or_default().push((path.clone(), owner.clone()));
        }
        for (child, parent, at) in &facts.heritage {
            let c = key(graph, path, child, *at);
            let p = key(graph, path, parent, *at);
            let pseudo_c = c.clone().unwrap_or_else(|| (path.clone(), child.clone()));
            let pseudo_p = p.clone().unwrap_or_else(|| (path.clone(), parent.clone()));
            if p.is_none() {
                unknown.entry(parent.clone()).or_default().push(pseudo_p.clone());
            }
            if pseudo_c != pseudo_p {
                parents.entry(pseudo_c.clone()).or_default().push(p.clone());
                children.entry(pseudo_p).or_default().push(pseudo_c);
                if let (Some(c), Some(p)) = (c, p) {
                    inherits.push((c, p));
                }
            }
        }
        let mut marked: Vec<(&String, bool)> = facts.dynamic.iter().map(|n| (n, true)).chain(facts.literals.iter().map(|n| (n, false))).collect();
        marked.sort();
        for (name, is_dynamic) in marked {
            let at = facts.owners.get(name).map(|(_, at)| *at).unwrap_or(0);
            let k = match key(graph, path, name, at) {
                Some(k) => k,
                None => {
                    let pseudo = (path.clone(), name.clone());
                    unknown.entry(name.clone()).or_default().push(pseudo.clone());
                    pseudo
                }
            };
            if is_dynamic {
                dynamic.insert(k);
            } else {
                literals.insert(k);
            }
        }
    }
    for list in unknown.values_mut() {
        list.sort();
        list.dedup();
    }
    // the identities `k` may be: itself and the unknown names equal to its name (other files)
    let aliases = |k: &Key| -> Vec<Key> {
        let mut out = vec![k.clone()];
        out.extend(unknown.get(&k.1).into_iter().flatten().filter(|u| *u != k).cloned());
        out
    };
    // the node of a constructor or class
    let node_of = |graph: &CodeGraph, k: &Key| -> Option<NodeId> {
        let found: Vec<NodeId> = graph
            .iter_nodes()
            .filter(|(_, n)| {
                matches!(n.node_type, NodeType::Function | NodeType::Class)
                    && n.properties.get_string("path") == Some(k.0.as_str())
                    && n.properties.get_string("name") == Some(k.1.as_str())
                    && n.properties.get_string("js_assigned_to").is_none()
            })
            .map(|(id, _)| id)
            .collect();
        match found.as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    };
    let mut added = HashSet::new();
    for (c, p) in &inherits {
        // a dynamic chain has an unknown end
        if aliases(c).iter().any(|a| dynamic.contains(a)) {
            continue;
        }
        let (Some(from), Some(to)) = (node_of(graph, c), node_of(graph, p)) else { continue };
        // an `Extends` already proven by another resolver (ES classes) is not repeated
        let present = graph
            .get_edges_between(from, to)
            .unwrap_or_default()
            .iter()
            .any(|e| graph.get_edge(*e).is_ok_and(|e| e.edge_type == EdgeType::Extends));
        if !present && added.insert((from, to)) {
            let props = PropertyMap::new()
                .with("resolver", INHERITS)
                .with("resolved_by", INHERITS)
                .with("resolution_status", "resolved_static")
                .with("resolver_evidence_version", 1i64);
            let _ = graph.add_edge(from, to, EdgeType::Extends, props);
        }
    }
    // does a descendant of `k` write or declare `n`
    let overridden = |k: &Key, n: &str| -> bool {
        let mut queue: VecDeque<Key> = aliases(k).iter().flat_map(|a| children.get(a).cloned().unwrap_or_default()).collect();
        let mut seen: HashSet<Key> = HashSet::from([k.clone()]);
        while let Some(d) = queue.pop_front() {
            if !seen.insert(d.clone()) {
                continue;
            }
            let declares = members.get(&d).is_some_and(|m| m.get(n).copied().unwrap_or(0) > 0)
                || files.get(&d.0).is_some_and(|f| f.this_members.contains(n) || f.classes.get(&d.1).is_some_and(|m| m.iter().any(|x| x == n)));
            if declares {
                return true;
            }
            queue.extend(children.get(&d).cloned().unwrap_or_default());
        }
        false
    };
    // the function assigned to the only write of `K.prototype.n`
    let member_target = |graph: &CodeGraph, k: &Key, n: &str| -> Option<NodeId> {
        let mut found = Vec::new();
        for (path, owner) in writers.get(k).into_iter().flatten() {
            let assigned = format!("{owner}.prototype.{n}");
            found.extend(graph.iter_nodes().filter(|(_, node)| {
                node.node_type == NodeType::Function
                    && node.properties.get_string("path") == Some(path.as_str())
                    && node.properties.get_string("js_assigned_to") == Some(assigned.as_str())
            }).map(|(id, _)| id));
        }
        match found.as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    };

    // `n` on the proven base chain of `k`, which writes no `n`
    let inherited = |graph: &CodeGraph, k: &Key, n: &str| -> Result<Option<NodeId>, &'static str> {
        let mut current = k.clone();
        let mut seen: HashSet<Key> = HashSet::from([k.clone()]);
        for _ in 0..8 {
            let identities = aliases(&current);
            if identities.iter().any(|a| dynamic.contains(a)) {
                return Err("unproven_base");
            }
            let found: Vec<&Option<Key>> = identities.iter().flat_map(|a| parents.get(a).into_iter().flatten()).collect();
            if found.is_empty() {
                return Ok(None);
            }
            if found.iter().any(|p| p.is_none()) || identities.iter().any(|a| literals.contains(a)) {
                return Err("unproven_base");
            }
            let distinct: HashSet<&Key> = found.iter().filter_map(|p| p.as_ref()).collect();
            if distinct.len() != 1 {
                return Err("unproven_base");
            }
            let parent = distinct.into_iter().next().unwrap().clone();
            if !seen.insert(parent.clone()) {
                return Err("unproven_base");
            }
            let identities = aliases(&parent);
            if identities.iter().any(|a| open.contains(a)) {
                return Err("open_prototype");
            }
            let file = files.get(&parent.0);
            if file.is_some_and(|f| f.classes.get(&parent.1).is_some_and(|m| m.iter().any(|x| x == n))) {
                return Err("unproven_base");
            }
            if file.is_some_and(|f| f.this_members.contains(n)) {
                return Err("written_elsewhere");
            }
            let written = |a: &Key| members.get(a).and_then(|m| m.get(n)).copied().unwrap_or(0);
            let own = written(&parent);
            let alias: u64 = identities.iter().skip(1).map(written).sum();
            if alias > 0 || own > 1 {
                return Err("written_elsewhere");
            }
            if own == 1 {
                return Ok(member_target(graph, &parent, n));
            }
            current = parent;
        }
        Err("unproven_base")
    };

    // sites
    let callers: Vec<(NodeId, String, Vec<Value>)> = graph
        .iter_nodes()
        .filter_map(|(id, n)| {
            let raw = n.properties.get_string("typescript_prototype_sites")?;
            let path = n.properties.get_string("path")?.to_owned();
            Some((id, path, serde_json::from_str::<Vec<Value>>(raw).ok()?))
        })
        .collect();
    for (caller, path, entries) in callers {
        for entry in entries {
            let (Some(owner), Some(member), Some(id)) = (entry["owner"].as_str(), entry["member"].as_str(), entry["site"]["callSiteId"].as_str())
            else {
                continue;
            };
            let at = entry["site"]["startByte"].as_u64().unwrap_or(0) as usize;
            // an unknown constructor keeps the file-local decision
            let Some(k) = key(graph, &path, owner, at) else { continue };
            let own = entry["kind"].as_str() == Some("own");
            let identities = aliases(&k);
            let written = members.get(&k).and_then(|m| m.get(member)).copied().unwrap_or(0);
            let written_alias: u64 =
                identities.iter().skip(1).map(|a| members.get(a).and_then(|m| m.get(member)).copied().unwrap_or(0)).sum();
            let mapper_target = entry["target"].as_u64().map(|t| t as NodeId);
            let mut through_base = false;
            let decision: Result<Option<NodeId>, &str> = if identities.iter().any(|a| open.contains(a)) {
                Err("open_prototype")
            } else if written_alias > 0
                || (own && written > 0)
                || (!own && (written > 1 || (k.0 != path && files.get(&k.0).is_some_and(|f| f.this_members.contains(member)))))
            {
                Err("written_elsewhere")
            } else if overridden(&k, member) {
                Err("subclass_override")
            } else if own {
                Ok(mapper_target)
            } else if written == 1 {
                Ok(mapper_target.or_else(|| member_target(graph, &k, member)))
            } else {
                through_base = true;
                inherited(graph, &k, member)
            };
            let existing: Vec<(codegraph::EdgeId, NodeId)> = graph
                .get_neighbors(caller, codegraph::Direction::Outgoing)
                .unwrap_or_default()
                .into_iter()
                .flat_map(|t| graph.get_edges_between(caller, t).unwrap_or_default())
                .filter_map(|e| {
                    let edge = graph.get_edge(e).ok()?;
                    (edge.edge_type == EdgeType::Calls
                        && edge.properties.get_string("resolver") == Some(RESOLVER)
                        && edge.properties.get_string("call_site_id") == Some(id))
                    .then_some((e, edge.target_id))
                })
                .collect();
            let target = decision.ok().flatten();
            let mut kept = false;
            for (edge, to) in &existing {
                if Some(*to) == target && !kept {
                    kept = true;
                } else {
                    let _ = graph.delete_edge(*edge);
                }
            }
            if let (Some(to), false) = (target, kept) {
                let site = &entry["site"];
                let mut props = PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", RESOLVER)
                    .with("binding", site["callee"].as_str().unwrap_or(member))
                    .with("call_site_id", id)
                    .with("is_direct", true)
                    .with("prototype_cross_file", true);
                if through_base {
                    props = props.with("inherited", true);
                }
                for (source, destination) in [
                    ("line", "call_site_line"),
                    ("startByte", "call_site_start_byte"),
                    ("endByte", "call_site_end_byte"),
                    ("endLine", "call_site_end_line"),
                    ("column", "call_site_column"),
                    ("endColumn", "call_site_end_column"),
                ] {
                    if let Some(value) = site[source].as_i64() {
                        props = props.with(destination, value);
                    }
                }
                if let (Some(line), Some(name)) = (site["line"].as_i64(), site["nameLine"].as_i64()) {
                    props = props.with("call_site_line", name).with("call_site_start_line", line);
                }
                let _ = graph.add_edge(caller, to, EdgeType::Calls, props);
            }
            let site = match (target, decision) {
                (Some(_), _) => None,
                (None, Err(reason)) => {
                    let mut site = entry["site"].clone();
                    site["prototypeBlocked"] = Value::from(reason);
                    Some(site)
                }
                (None, Ok(_)) => Some(entry["site"].clone()),
            };
            let Ok(node) = graph.get_node(caller) else { continue };
            if let Some(props) = with_site(&node.properties, site.as_ref(), id) {
                let _ = graph.update_node_properties(caller, props);
            }
        }
    }
}

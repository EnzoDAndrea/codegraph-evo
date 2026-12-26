// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! COBOL cross-file
//! evidence. COPY/INCLUDE members resolve to the unique file of that name, PERFORMs
//! not found in their file resolve to a unique procedure of the copied members
//! (transitively), literal CALLs to the unique program with that PROGRAM-ID.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

fn is_cobol(graph: &CodeGraph, id: NodeId) -> bool {
    graph.get_node(id).is_ok_and(|n| n.properties.get_string("language") == Some("cobol"))
}

fn stem(path: &str) -> String {
    Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("").to_uppercase()
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let files: HashMap<String, NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::CodeFile && n.properties.get_string("language") == Some("cobol"))
        .filter_map(|(id, n)| n.properties.get_string("path").map(|p| (p.to_owned(), id)))
        .collect();
    if files.is_empty() {
        return;
    }
    let mut by_stem: HashMap<String, Vec<NodeId>> = HashMap::new();
    for (path, id) in &files {
        by_stem.entry(stem(path)).or_default().push(*id);
    }
    let path_of: HashMap<NodeId, String> = files.iter().map(|(p, id)| (*id, p.clone())).collect();

    // COPY/INCLUDE → member file (unique name, not the file itself).
    let mut copies: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    let mut new_imports = Vec::new();
    for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Imports) {
        if !files.values().any(|f| *f == edge.source_id) {
            continue;
        }
        let Ok(module) = graph.get_node(edge.target_id) else { continue };
        if module.node_type != NodeType::Module {
            continue;
        }
        let name = module.properties.get_string("name").unwrap_or("").to_uppercase();
        // `COPY "dir/member.cpy"`
        let name = if by_stem.contains_key(&name) || !name.contains(['.', '/']) { name } else { stem(&name) };
        let targets: Vec<NodeId> = by_stem.get(&name).into_iter().flatten().copied().filter(|t| *t != edge.source_id).collect();
        if let [target] = targets.as_slice() {
            copies.entry(edge.source_id).or_default().push(*target);
            new_imports.push((edge.source_id, *target, edge.properties.get_int("import_line"), name));
        }
    }
    for (source, target, line, name) in new_imports {
        let exists = graph.get_edges_between(source, target).unwrap_or_default().iter().any(|id| {
            graph.get_edge(*id).is_ok_and(|e| e.edge_type == EdgeType::Imports && e.properties.get_int("import_line") == line)
        });
        if !exists {
            let mut props = PropertyMap::new()
                .with("imported_symbol", name)
                .with("resolved_path", path_of[&target].clone())
                .with("resolver_evidence_version", 1i64)
                .with("resolved_by", "cobol_copybook_v1");
            if let Some(line) = line {
                props = props.with("import_line", line);
            }
            let _ = graph.add_edge(source, target, EdgeType::Imports, props);
        }
    }

    // Procedures per file and programs by PROGRAM-ID.
    let mut procedures: HashMap<NodeId, Vec<(String, NodeId)>> = HashMap::new();
    let mut programs: HashMap<String, Vec<NodeId>> = HashMap::new();
    let mut section_of: HashMap<NodeId, String> = HashMap::new();
    // the program that contains a program or a procedure
    let mut container: HashMap<NodeId, NodeId> = HashMap::new();
    for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Contains) {
        let (Ok(parent), Ok(child)) = (graph.get_node(edge.source_id), graph.get_node(edge.target_id)) else { continue };
        if parent.properties.get_string("cobol_kind").is_some() {
            container.insert(edge.target_id, edge.source_id);
        }
        if parent.properties.get_string("cobol_kind") == Some("section") && child.properties.get_string("cobol_kind") == Some("paragraph") {
            section_of.insert(edge.target_id, parent.properties.get_string("name").unwrap_or("").to_uppercase());
        }
    }
    for (id, node) in graph.iter_nodes() {
        if node.properties.get_string("language") != Some("cobol") {
            continue;
        }
        let name = node.properties.get_string("name").unwrap_or("").to_uppercase();
        let Some(file) = node.properties.get_string("path").and_then(|p| files.get(p)) else { continue };
        match (node.node_type, node.properties.get_string("cobol_kind")) {
            (NodeType::Function, Some("section" | "paragraph")) => procedures.entry(*file).or_default().push((name, id)),
            (NodeType::Class, Some("program")) => programs.entry(name).or_default().push(id),
            _ => {}
        }
    }

    // Transitive closure of the members copied by a file.
    let closure = |file: NodeId, own: &dyn Fn(NodeId) -> bool| -> Vec<NodeId> {
        let mut seen = HashSet::from([file]);
        let mut order = Vec::new();
        let mut stack: Vec<NodeId> = copies.get(&file).into_iter().flatten().copied().filter(|m| own(*m)).collect();
        stack.reverse();
        while let Some(next) = stack.pop() {
            if seen.insert(next) {
                order.push(next);
                let mut more = copies.get(&next).cloned().unwrap_or_default();
                more.reverse();
                stack.extend(more);
            }
        }
        order
    };

    let every: HashSet<NodeId> = programs.values().flatten().copied().collect();
    // the programs around a node, innermost first (a program is around itself)
    let around = |id: NodeId| -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut at = Some(id);
        while let Some(n) = at.filter(|n| !out.contains(n)) {
            out.push(n);
            at = container.get(&n).copied();
        }
        out.retain(|n| every.contains(n));
        out
    };
    let enclosing: HashMap<NodeId, Vec<NodeId>> = every.iter().map(|p| (*p, around(*p)[1..].to_vec())).collect();
    let common: HashSet<NodeId> = every.iter().copied().filter(|p| graph.get_node(*p).is_ok_and(|n| n.properties.get_bool("cobol_common") == Some(true))).collect();
    // a contained program is visible to the program that contains it and, when it is COMMON, to the others contained there;
    // everywhere else the name is that of a program no other contains
    let called = |from: &[NodeId], name: &str| -> Option<NodeId> {
        let named = programs.get(name)?;
        let inner: Vec<NodeId> = named.iter().copied().filter(|p| {
            let Some(outer) = enclosing[p].first() else { return false };
            from.first() == Some(outer) || common.contains(p) && from.contains(outer) && !from.contains(p)
        }).collect();
        let found = if inner.is_empty() { named.iter().copied().filter(|p| enclosing[p].is_empty()).collect() } else { inner };
        let [one] = found[..] else { return None };
        Some(one)
    };
    // the lines of each program without those of the programs it contains, to know whose text a COPY is
    let mut spans: HashMap<String, Vec<(NodeId, i64, i64)>> = HashMap::new();
    for p in &every {
        let Ok(node) = graph.get_node(*p) else { continue };
        if let (Some(path), Some(from), Some(to)) = (node.properties.get_string("path"), node.properties.get_int("line_start"), node.properties.get_int("line_end")) {
            spans.entry(path.to_owned()).or_default().push((*p, from, to));
        }
    }
    let mut copied_by: HashMap<(NodeId, NodeId), HashSet<Option<NodeId>>> = HashMap::new();
    for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Imports) {
        if let (Some(path), Some(line)) = (path_of.get(&edge.source_id), edge.properties.get_int("import_line")) {
            let owner = spans.get(path).into_iter().flatten().filter(|(_, from, to)| *from <= line && line <= *to).max_by_key(|(p, _, _)| enclosing[p].len()).map(|(p, _, _)| *p);
            copied_by.entry((edge.source_id, edge.target_id)).or_default().insert(owner);
        }
    }

    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("unresolved_call_sites").is_some())
        .map(|(id, _)| id)
        .filter(|id| is_cobol(graph, *id))
        .collect();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let Some(file) = node.properties.get_string("path").and_then(|p| files.get(p)).copied() else { continue };
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let from = around(caller);
        // a paragraph copied into another program of the file is not one of this program
        let members = closure(file, &|member| from.is_empty() || copied_by.get(&(file, member)).is_none_or(|owners| owners.contains(&None) || owners.contains(&from.first().copied())));
        let total = sites.len();
        let mut remaining = Vec::new();
        for site in sites {
            let target = site["callee"].as_str().unwrap_or("").to_uppercase();
            let resolved = match site["kind"].as_str() {
                Some("perform") => {
                    let qualifier = site["qualifier"].as_str().map(str::to_uppercase);
                    let found: Vec<NodeId> = members
                        .iter()
                        .flat_map(|m| procedures.get(m).into_iter().flatten())
                        .filter(|(name, id)| *name == target && qualifier.as_ref().is_none_or(|q| section_of.get(id) == Some(q)))
                        .map(|(_, id)| *id)
                        .collect();
                    (found.len() == 1).then(|| (found[0], "cobol_copybook_v1"))
                }
                Some("call") => called(&from, &target).map(|p| (p, "cobol_program_id_v1")),
                _ => None,
            };
            let Some((callee, resolver)) = resolved else {
                remaining.push(site);
                continue;
            };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", resolver)
                .with("resolved_by", resolver)
                .with("is_direct", "true")
                .with("call_site_kind", site["kind"].as_str().unwrap_or(""))
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            for (source, destination) in [("line", "call_site_line"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            if let Some(thru) = site["thru"].as_str() {
                props = props.with("cobol_thru", thru.to_owned());
            }
            let _ = graph.add_edge(caller, callee, EdgeType::Calls, props);
        }
        let names: Vec<String> = remaining
            .iter()
            .filter(|s| s["isDirect"].as_bool() != Some(false))
            .filter_map(|s| s["callee"].as_str().map(str::to_owned))
            .fold(Vec::new(), |mut acc, n| {
                if !acc.contains(&n) {
                    acc.push(n);
                }
                acc
            });
        if remaining.len() == total {
            continue;
        }
        // Same convention as the generic resolver: filtered lists, possibly empty.
        let props = node
            .properties
            .clone()
            .with("unresolved_count", names.len().max(remaining.len()) as i64)
            .with("unresolved_calls", names)
            .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        let _ = graph.update_node_properties(caller, props);
    }
}

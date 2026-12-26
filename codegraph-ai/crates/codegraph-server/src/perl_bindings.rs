// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Perl sub sites resolved to
//! the sub of their package. An unqualified name is looked up in the package of its
//! statement, a qualified one in its package: first among the subs of the same file, then,
//! for packages other than `main` (a script is a program of its own), the only sub of that
//! package in the repository. `Class->m` is a static class method; a dynamic invocant or
//! `SUPER::` is not provable.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::HashMap;

/// the package nodes of the repository; `use`/`require`
/// edges moved to the package a repository file declares (one file, not a test program); the explicit import lists of
/// each (file, package); `Extends` from a package to its parent package (the one of the same file, else the only one
/// of the repository). Returns the import lists.
fn packages_and_imports(graph: &mut CodeGraph) -> HashMap<(String, String), Vec<(String, Vec<String>)>> {
    let mut packages: HashMap<String, Vec<(String, NodeId)>> = HashMap::new();
    let mut with_parents: Vec<(NodeId, String, Vec<String>)> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if node.node_type != NodeType::Class || p.get_string("language") != Some("perl") || p.get_string("perl_kind") != Some("package") {
            continue;
        }
        let path = p.get_string("path").unwrap_or("").to_owned();
        let name = p.get_string("name").unwrap_or("").to_owned();
        if let Some(parents) = p.get_string_list_compat("perl_parents") {
            with_parents.push((id, path.clone(), parents));
        }
        packages.entry(name).or_default().push((path, id));
    }
    // a package of the repository: declared by one file that perl can load (not a `.t` program)
    let loadable = |name: &str| -> Option<NodeId> {
        let list: Vec<&(String, NodeId)> = packages.get(name)?.iter().filter(|(p, _)| !p.ends_with(".t")).collect();
        match list.as_slice() {
            [(_, id)] => Some(*id),
            _ => None,
        }
    };
    let mut lists: HashMap<(String, String), Vec<(String, Vec<String>)>> = HashMap::new();
    let mut moves = Vec::new();
    for (edge_id, edge) in graph.iter_edges() {
        if edge.edge_type != EdgeType::Imports {
            continue;
        }
        let Some(package) = edge.properties.get_string("perl_package") else { continue };
        let Ok(module) = graph.get_node(edge.target_id) else { continue };
        if module.node_type != NodeType::Module {
            continue;
        }
        let Some(path) = graph.get_node(edge.source_id).ok().and_then(|f| f.properties.get_string("path")) else { continue };
        let name = module.properties.get_string("name").unwrap_or("").to_owned();
        let symbols = edge.properties.get_string_list_compat("perl_imported").unwrap_or_default();
        if !symbols.is_empty() {
            lists.entry((path.to_owned(), package.to_owned())).or_default().push((name.clone(), symbols));
        }
        if let Some(target) = loadable(&name) {
            let target_path = graph.get_node(target).ok().and_then(|t| t.properties.get_string("path").map(str::to_owned)).unwrap_or_default();
            let props = edge
                .properties
                .clone()
                .with("resolver", "perl_package_v1")
                .with("resolved_by", "perl_package")
                .with("resolver_evidence_version", 1i64)
                .with("resolved_path", target_path);
            moves.push((edge_id, edge.source_id, target, props));
        }
    }
    let mut moved_from = Vec::new();
    for (edge_id, source, target, props) in moves {
        if let Ok(edge) = graph.get_edge(edge_id) {
            moved_from.push(edge.target_id);
        }
        let _ = graph.delete_edge(edge_id);
        let _ = graph.add_edge(source, target, EdgeType::Imports, props);
    }
    // the external module node of a file whose every `use`/`require` moved to the
    // repository's package is left with no edge: it denotes nothing and is removed
    moved_from.sort();
    moved_from.dedup();
    for module in moved_from {
        let external = graph.get_node(module).is_ok_and(|m| {
            m.node_type == NodeType::Module && m.properties.get_string("is_external") == Some("true") && m.properties.get_string("language") == Some("perl")
        });
        let linked = graph.get_neighbors(module, codegraph::Direction::Both).is_ok_and(|n| !n.is_empty());
        if external && !linked {
            let _ = graph.delete_node(module);
        }
    }
    for (class, path, parents) in with_parents {
        for parent in parents {
            let same_file: Vec<NodeId> = packages.get(&parent).into_iter().flatten().filter(|(p, id)| *p == path && *id != class).map(|(_, id)| *id).collect();
            let target = match same_file.as_slice() {
                [id] => Some(*id),
                [] => loadable(&parent),
                _ => None,
            };
            let exists = |t: NodeId| graph.get_edges_between(class, t).unwrap_or_default().iter().any(|e| graph.get_edge(*e).is_ok_and(|e| e.edge_type == EdgeType::Extends));
            if let Some(target) = target.filter(|t| *t != class && !exists(*t)) {
                let props = PropertyMap::new().with("resolver", "perl_parent_v1").with("resolved_by", "perl_parent").with("perl_parent", parent.clone());
                let _ = graph.add_edge(class, target, EdgeType::Extends, props);
            }
        }
    }
    lists
}

pub fn resolve(graph: &mut CodeGraph) {
    let import_lists = packages_and_imports(graph);
    // (path, package, name) -> sub nodes, in source order; (package, name) -> paths
    let mut local: HashMap<(String, String, String), Vec<(i64, NodeId)>> = HashMap::new();
    let mut global: HashMap<(String, String), Vec<(String, NodeId)>> = HashMap::new();
    let mut callers: Vec<NodeId> = Vec::new();
    // `package::name` of the typeglobs assigned anywhere in the repository
    let mut rebound: std::collections::HashSet<String> = std::collections::HashSet::new();
    // package -> parents, and the (package, name) generated at run time (accessors)
    let mut parents_of: HashMap<String, Vec<String>> = HashMap::new();
    let mut generated: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    // the packages of the repository, and what is written to the keys of their objects
    let mut known: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut fields: HashMap<String, Vec<(String, Option<(String, String)>)>> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        if node.properties.get_string("language") != Some("perl") {
            continue;
        }
        if node.node_type == NodeType::Class && node.properties.get_string("perl_kind") == Some("package") {
            let name = node.properties.get_string("name").unwrap_or("").to_owned();
            if let Some(written) = node.properties.get_string("perl_fields").and_then(|s| serde_json::from_str::<Vec<_>>(s).ok()) {
                fields.entry(name.clone()).or_default().extend(written);
            }
            known.insert(name);
            if let (Some(name), Some(parents)) = (node.properties.get_string("name"), node.properties.get_string_list_compat("perl_parents")) {
                parents_of.entry(name.to_owned()).or_default().extend(parents);
            }
        }
        if node.properties.get_bool("perl_dynamic") == Some(true) {
            if let (Some(package), Some(name)) = (node.properties.get_string("parent_class"), node.properties.get_string("name")) {
                generated.insert((package.to_owned(), name.to_owned()));
            }
        }
        if let Some(names) = node.properties.get_string_list("perl_rebound_subs") {
            rebound.extend(names.iter().cloned());
        }
        if node.node_type == NodeType::Function && node.properties.get_int("perl_sub").is_some() {
            let path = node.properties.get_string("path").unwrap_or("").to_owned();
            let package = node.properties.get_string("parent_class").unwrap_or("main").to_owned();
            let name = node.properties.get_string("name").unwrap_or("").to_owned();
            let line = node.properties.get_int("line_start").unwrap_or(0);
            local.entry((path.clone(), package.clone(), name.clone())).or_default().push((line, id));
            // a test program (`.t`) is never loaded by another file: its subs are visible only in it
            if !path.ends_with(".t") {
                global.entry((package, name)).or_default().push((path, id));
            }
        }
        if node.properties.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if callers.is_empty() {
        return;
    }
    callers.sort();
    for subs in local.values_mut() {
        subs.sort();
    }
    // A sub of a package: the file's (the last definition wins), else the repository's
    // only one (not for `main`).
    let find = |path: &str, package: &str, name: &str| -> Result<NodeId, &'static str> {
        if rebound.contains(&format!("{package}::{name}")) {
            return Err("rebound");
        }
        if let Some(subs) = local.get(&(path.to_owned(), package.to_owned(), name.to_owned())) {
            return Ok(subs.last().unwrap().1);
        }
        if package == "main" {
            return Err("external");
        }
        match global.get(&(package.to_owned(), name.to_owned())).map(Vec::as_slice) {
            Some([(_, id)]) => Ok(*id),
            Some([_, _, ..]) => Err("ambiguous"),
            _ => Err("external"),
        }
    };
    // a method of a class, else of its parents in Perl's order (depth first), with the class that has
    // it; a name generated at run time or an ambiguous one stops the lookup
    let lookup = |path: &str, class: &str, name: &str| -> Result<(NodeId, String), &'static str> {
        let mut stack = vec![class.to_owned()];
        let mut seen = std::collections::HashSet::new();
        while let Some(c) = stack.pop() {
            if !seen.insert(c.clone()) {
                continue;
            }
            if generated.contains(&(c.clone(), name.to_owned())) {
                return Err("dynamic_dispatch");
            }
            // a parent outside the repository may have the method (of Exporter's, the names are known)
            let exporter = c == "Exporter" && !["import", "unimport", "export", "require_version"].iter().any(|m| name.starts_with(m));
            if !known.contains(&c) && !exporter {
                return Err("external_parent");
            }
            match find(path, &c, name) {
                Ok(id) => return Ok((id, c)),
                Err("external") => stack.extend(parents_of.get(&c).into_iter().flatten().rev().cloned()),
                Err(other) => return Err(other),
            }
        }
        Err("dynamic_dispatch")
    };
    // the sub gives objects of the class it is called on: it blesses them, or its parent's constructor does
    let constructs = |path: &str, class: &str, sub: &str| -> bool {
        let mut found = lookup(path, class, sub);
        for _ in 0..16 {
            let Ok((id, owner)) = found else { return false };
            match graph.get_node(id).ok().and_then(|n| n.properties.get_string("perl_constructs").map(str::to_owned)).as_deref() {
                Some("bless") => return true,
                Some("super") => {
                    let mut parents = parents_of.get(&owner).into_iter().flatten().map(|p| lookup(path, p, sub));
                    found = parents.find(|r| r.is_ok()).unwrap_or(Err("external"));
                }
                _ => return false,
            }
        }
        false
    };
    // a package of the repository (transitively) below `package` that defines or generates
    // `name` (it would override the method for its instances)
    let overridden = |package: &str, name: &str| -> bool {
        let mut stack = vec![package.to_owned()];
        let mut seen = std::collections::HashSet::new();
        while let Some(p) = stack.pop() {
            for (child, parents) in &parents_of {
                if parents.iter().any(|x| *x == p) && seen.insert(child.clone()) {
                    if global.contains_key(&(child.clone(), name.to_owned()))
                        || local.keys().any(|(_, pk, n)| pk == child && n == name)
                        || generated.contains(&(child.clone(), name.to_owned()))
                    {
                        return true;
                    }
                    stack.push(child.clone());
                }
            }
        }
        false
    };
    // the constructor whose object the key of the objects of a package holds: every value written by
    // the package, by those above it and by those below it
    let held = |package: &str, key: &str| -> Option<(String, String)> {
        let mut family = vec![package.to_owned()];
        let mut above = vec![package.to_owned()];
        while let Some(p) = above.pop() {
            for up in parents_of.get(&p).into_iter().flatten() {
                if !family.contains(up) {
                    family.push(up.clone());
                    above.push(up.clone());
                }
            }
        }
        let mut below = vec![package.to_owned()];
        while let Some(p) = below.pop() {
            for (child, _) in parents_of.iter().filter(|(_, parents)| parents.contains(&p)) {
                if !family.contains(child) {
                    family.push(child.clone());
                    below.push(child.clone());
                }
            }
        }
        let written: Vec<&(String, Option<(String, String)>)> = family.iter().filter_map(|p| fields.get(p)).flatten().collect();
        if written.iter().any(|(k, _)| k == "*") {
            return None;
        }
        let mut values = written.into_iter().filter(|(k, _)| k == key).map(|(_, v)| v);
        let first = values.next()?.clone()?;
        values.all(|v| v.as_ref() == Some(&first)).then_some(first)
    };
    // a method of the class or of a parent gives its receiver another class (`bless $self, 'D'`)
    let turned = |package: &str| -> bool {
        let mut above = vec![package.to_owned()];
        let mut seen = std::collections::HashSet::new();
        while let Some(p) = above.pop() {
            if seen.insert(p.clone()) {
                if fields.get(&p).is_some_and(|f| f.iter().any(|(key, _)| key == "*bless")) {
                    return true;
                }
                above.extend(parents_of.get(&p).into_iter().flatten().cloned());
            }
        }
        false
    };
    let mut built: HashMap<(NodeId, usize), Option<NodeId>> = HashMap::new();
    for caller in &callers {
        let Ok(node) = graph.get_node(*caller) else { continue };
        let path = node.properties.get_string("path").unwrap_or("");
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap_or("[]")).unwrap_or_default();
        for (i, site) in sites.iter().enumerate() {
            let field = site["selfField"].as_str().and_then(|key| held(site["package"].as_str()?, key));
            let (class, sub) = field.as_ref().map_or((site["constructed"][0].as_str(), site["constructed"][1].as_str()), |(c, s)| (Some(c), Some(s)));
            let (Some(class), Some(sub), Some(name)) = (class, sub, site["rawCallee"].as_str()) else { continue };
            let target = (constructs(path, class, sub) && !turned(class)).then(|| lookup(path, class, name).ok()).flatten().map(|(id, _)| id);
            built.insert((*caller, i), target);
        }
    }
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for (i, mut site) in sites.into_iter().enumerate() {
            if site["reason"].as_str() != Some("perl_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let name = site["rawCallee"].as_str().unwrap_or("").to_owned();
            let kind = site["kind"].as_str().unwrap_or("").to_owned();
            let qualifier = site["qualifier"].as_str().map(str::to_owned);
            let current = site["package"].as_str().unwrap_or("main").to_owned();
            let outcome: Result<(NodeId, &'static str), &'static str> = if kind == "method" {
                match (&qualifier, site["dynamic"].as_bool().unwrap_or(false)) {
                    (Some(class), false) => match find(&path, class, &name) {
                        // `C->m` of a parent
                        Err("external") if known.contains(class) => lookup(&path, class, &name).map(|(id, _)| (id, "perl_inherited_method_v1")).map_err(|_| "inherited_or_external"),
                        found => found.map(|id| (id, "perl_class_method_v1")).map_err(|e| if e == "external" { "inherited_or_external" } else { e }),
                    },
                    // `$x->SUPER::m` starts at the parents of the package of the sub, `$x->P::m` at P
                    (Some(class), true) if class == "SUPER" || known.contains(class) => {
                        let mut from = if class == "SUPER" { parents_of.get(&current).cloned().unwrap_or_default() } else { vec![class.clone()] }.into_iter();
                        loop {
                            match from.next().map(|p| lookup(&path, &p, &name)) {
                                Some(Ok((id, _))) => break Ok((id, "perl_super_method_v1")),
                                Some(Err("dynamic_dispatch")) => {}
                                _ => break Err("dynamic_dispatch"),
                            }
                        }
                    }
                    // `$x->m` with `$x` built by a constructor of the repository
                    (None, true) if built.get(&(caller, i)).is_some_and(Option::is_some) => {
                        built[&(caller, i)].map(|id| (id, "perl_constructed_v1")).ok_or("dynamic_dispatch")
                    }
                    // `$self->m` with `m` of the sub's own package (not `main`), no
                    // repository descendant overriding it and no accessor of that name generated in the package
                    (None, true)
                        if site["selfInvocant"].as_bool().unwrap_or(false)
                            && current != "main"
                            && !generated.contains(&(current.clone(), name.clone()))
                            && !overridden(&current, &name)
                            && !turned(&current) =>
                    {
                        match find(&path, &current, &name) {
                            // a method of a parent
                            Err("external") => lookup(&path, &current, &name).map(|(id, _)| (id, "perl_inherited_method_v1")),
                            found => found.map(|id| (id, "perl_self_method_v1")),
                        }
                        .map_err(|_| "dynamic_dispatch")
                    }
                    _ => Err("dynamic_dispatch"),
                }
            } else {
                let package = qualifier.clone().unwrap_or(current);
                // `use M qw(f)` aliases `f` of the package to the sub of M (a sub of the file's
                // own package redefines it): the unique sub of M in the repository
                let imported = if qualifier.is_none() && !local.contains_key(&(path.clone(), package.clone(), name.clone())) {
                    let mut modules: Vec<&String> = import_lists
                        .get(&(path.clone(), package.clone()))
                        .into_iter()
                        .flatten()
                        .filter(|(_, symbols)| symbols.contains(&name))
                        .map(|(m, _)| m)
                        .collect();
                    modules.sort();
                    modules.dedup();
                    match modules.as_slice() {
                        [] => None,
                        [module] => match global.get(&((*module).clone(), name.clone())).map(Vec::as_slice) {
                            Some([_]) if rebound.contains(&format!("{module}::{name}")) => Some(Err("rebound")),
                            Some([(_, _)]) if package != "main" && global.contains_key(&(package.clone(), name.clone())) => Some(Err("ambiguous")),
                            Some([(_, id)]) => Some(Ok((*id, "perl_import_v1"))),
                            Some([_, _, ..]) => Some(Err("ambiguous")),
                            _ => None,
                        },
                        _ => Some(Err("ambiguous")),
                    }
                } else {
                    None
                };
                match imported {
                    Some(outcome) => outcome,
                    None => find(&path, &package, &name).map(|id| (id, "perl_package_v1")),
                }
            };
            let (callee, resolver) = match outcome {
                Ok(found) => found,
                Err(reason) => {
                    site["reason"] = reason.into();
                    remaining.push(site);
                    continue;
                }
            };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", resolver)
                .with("resolved_by", resolver.trim_end_matches("_v1"))
                .with("is_direct", "true")
                .with("call_site_callee", name)
                .with("call_site_kind", kind)
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            if let Some(q) = qualifier {
                props = props.with("call_site_qualifier", q);
            }
            for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte"), ("statementLine", "perl_statement_line"), ("statementEndLine", "perl_statement_end_line")] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            let _ = graph.add_edge(caller, callee, EdgeType::Calls, props);
        }
        if !changed {
            continue;
        }
        let names: Vec<String> = remaining.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).fold(Vec::new(), |mut acc, n| {
            if !acc.contains(&n) {
                acc.push(n);
            }
            acc
        });
        let mut props = node.properties.clone();
        if remaining.is_empty() {
            props = props.with("unresolved_call_sites", "[]".to_owned()).with("unresolved_calls", Vec::<String>::new());
        } else {
            props = props.with("unresolved_calls", names).with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        }
        let _ = graph.update_node_properties(caller, props);
    }
}

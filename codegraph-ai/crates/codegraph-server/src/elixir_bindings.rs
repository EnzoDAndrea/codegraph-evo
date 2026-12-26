// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Elixir cross-file
//! evidence. Module names are global: a remote call `M.f(...)` (aliases expanded in the
//! file) resolves to the public function of the unique module `M` defined in the
//! repository that accepts the arity; a local call that no function of its module
//! defines resolves through the `import`s in scope (declared on an earlier line of the
//! module or of the calling function, `only`/`except` applied) when exactly one
//! imported module of the repository defines it.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::HashMap;

struct Function {
    id: NodeId,
    name: String,
    arity: i64,
    arity_min: i64,
    public: bool,
}

struct Import {
    target: String,
    line: i64,
    scope_function: Option<String>,
    only: Option<Vec<String>>,
    except: Vec<String>,
}

fn is_elixir(graph: &CodeGraph, id: NodeId) -> bool {
    graph.get_node(id).is_ok_and(|n| n.properties.get_string("language") == Some("elixir"))
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let mut modules: HashMap<String, Vec<NodeId>> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        if node.node_type == NodeType::Class && node.properties.get_string("language") == Some("elixir") {
            modules.entry(node.properties.get_string("name").unwrap_or("").to_owned()).or_default().push(id);
        }
    }
    if modules.is_empty() {
        return;
    }
    let mut functions: HashMap<NodeId, Vec<Function>> = HashMap::new();
    let mut imports: HashMap<NodeId, Vec<Import>> = HashMap::new();
    let mut owner: HashMap<NodeId, NodeId> = HashMap::new();
    for (_, edge) in graph.iter_edges() {
        if !is_elixir(graph, edge.source_id) {
            continue;
        }
        match edge.edge_type {
            EdgeType::Contains => {
                let Ok(child) = graph.get_node(edge.target_id) else { continue };
                // `@callback` declarations are never call targets; nor `def`s inside `quote`.
                if child.node_type != NodeType::Function
                    || child.properties.get_bool("is_signature") == Some(true)
                    || child.properties.get_bool("elixir_quoted") == Some(true)
                {
                    continue;
                }
                let p = &child.properties;
                owner.insert(edge.target_id, edge.source_id);
                functions.entry(edge.source_id).or_default().push(Function {
                    id: edge.target_id,
                    name: p.get_string("name").unwrap_or("").to_owned(),
                    arity: p.get_int("elixir_arity").unwrap_or(-1),
                    arity_min: p.get_int("elixir_arity_min").unwrap_or(-1),
                    public: p.get_string("visibility") == Some("public"),
                });
            }
            EdgeType::Imports => {
                let p = &edge.properties;
                // `use M`: the imports of the code M's `__using__` returns
                if p.get_string("elixir_directive") == Some("use") {
                    let Ok(module) = graph.get_node(edge.target_id) else { continue };
                    let Some([used]) = modules.get(module.properties.get_string("name").unwrap_or("")).map(Vec::as_slice) else { continue };
                    let Some(raw) = graph.get_node(*used).ok().and_then(|n| n.properties.get_string("elixir_using_imports").map(str::to_owned)) else { continue };
                    let list = |v: &Value| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect::<Vec<_>>());
                    for i in serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default() {
                        imports.entry(edge.source_id).or_default().push(Import {
                            target: i["target"].as_str().unwrap_or("").to_owned(),
                            line: p.get_int("import_line").unwrap_or(i64::MAX),
                            scope_function: p.get_string("elixir_scope_function").map(str::to_owned),
                            only: list(&i["only"]),
                            except: list(&i["except"]).unwrap_or_default(),
                        });
                    }
                    continue;
                }
                if p.get_string("elixir_directive") != Some("import") {
                    continue;
                }
                let Ok(module) = graph.get_node(edge.target_id) else { continue };
                imports.entry(edge.source_id).or_default().push(Import {
                    target: module.properties.get_string("name").unwrap_or("").to_owned(),
                    line: p.get_int("import_line").unwrap_or(i64::MAX),
                    scope_function: p.get_string("elixir_scope_function").map(str::to_owned),
                    only: p.get_string_list_compat("elixir_only"),
                    except: p.get_string_list_compat("elixir_except").unwrap_or_default(),
                });
            }
            _ => {}
        }
    }
    let unique_module = |name: &str| -> Option<NodeId> {
        match modules.get(name).map(Vec::as_slice) {
            Some([one]) => Some(*one),
            _ => None,
        }
    };
    let accepting = |module: NodeId, name: &str, arity: i64| -> Vec<&Function> {
        functions.get(&module).into_iter().flatten().filter(|f| f.public && f.name == name && f.arity_min <= arity && arity <= f.arity).collect()
    };

    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("elixir") && n.properties.get_string("unresolved_call_sites").is_some())
        .map(|(id, _)| id)
        .collect();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        // The module of the caller: itself (module-level sites) or the function's owner.
        let module = match node.node_type {
            NodeType::Class => Some(caller),
            NodeType::Function => owner.get(&caller).copied(),
            _ => None,
        };
        let caller_name = match (node.properties.get_string("name"), node.properties.get_int("elixir_arity")) {
            (Some(name), Some(arity)) => Some(format!("{name}/{arity}")),
            _ => None,
        };
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let total = sites.len();
        let mut remaining = Vec::new();
        for site in sites {
            let name = site["rawCallee"].as_str().unwrap_or("");
            let arity = site["arity"].as_i64().unwrap_or(-1);
            let line = site["line"].as_i64().unwrap_or(0);
            let resolved: Option<(NodeId, &'static str)> = match (site["target"].as_str(), site["reason"].as_str()) {
                (Some("remote"), Some("other_file")) => site["moduleExpanded"]
                    .as_str()
                    .and_then(unique_module)
                    .and_then(|m| match accepting(m, name, arity).as_slice() {
                        [one] => Some((one.id, "elixir_remote_v1")),
                        _ => None,
                    }),
                (Some("local"), Some("imported_or_kernel")) => {
                    let in_scope = module.and_then(|m| imports.get(&m)).into_iter().flatten().filter(|i| {
                        i.line < line && i.scope_function.as_ref().is_none_or(|f| Some(f) == caller_name.as_ref())
                    });
                    let mut candidates: Vec<NodeId> = Vec::new();
                    let mut opaque = false;
                    let key = format!("{name}/{arity}");
                    for import in in_scope {
                        // `only: :functions`/`:macros` (no list): the imported set is not proved.
                        if import.only.as_ref().is_some_and(|o| o.is_empty()) {
                            opaque = true;
                            continue;
                        }
                        let listed = import.only.as_ref().is_none_or(|o| o.iter().any(|e| *e == key))
                            && !import.except.iter().any(|e| *e == key);
                        if !listed {
                            continue;
                        }
                        if let Some(target) = unique_module(&import.target) {
                            candidates.extend(accepting(target, name, arity).iter().map(|f| f.id));
                        }
                    }
                    candidates.dedup();
                    match (candidates.as_slice(), opaque) {
                        ([one], false) => Some((*one, "elixir_import_v1")),
                        _ => None,
                    }
                }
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
                .with("call_site_kind", site["kind"].as_str().unwrap_or("").to_owned())
                .with("call_site_target", site["target"].as_str().unwrap_or("").to_owned())
                .with("call_site_callee", site["callee"].as_str().unwrap_or("").to_owned())
                .with("call_site_arity", arity)
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            if let Some(module) = site["module"].as_str() {
                props = props.with("call_site_module", module.to_owned());
            }
            for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            let _ = graph.add_edge(caller, callee, EdgeType::Calls, props);
        }
        if remaining.len() == total {
            continue;
        }
        let names: Vec<String> = remaining.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).fold(Vec::new(), |mut acc, n| {
            if !acc.contains(&n) {
                acc.push(n);
            }
            acc
        });
        let props = node
            .properties
            .clone()
            .with("unresolved_calls", names)
            .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        let _ = graph.update_node_properties(caller, props);
    }
    // `@behaviour B`, `@impl B`, `@derive P` ⇒ `References` from the module or
    // function to the unique repository module named (aliases already expanded), recomputed on every pass.
    const RESOLVER: &str = "elixir_annotation_v1";
    let stale: Vec<_> = graph.iter_edges().filter(|(_, e)| e.properties.get_string("resolver") == Some(RESOLVER)).map(|(id, _)| id).collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let mut edges: std::collections::BTreeMap<(NodeId, NodeId), (String, std::collections::BTreeSet<String>)> = Default::default();
    for (id, node) in graph.iter_nodes() {
        if node.properties.get_string("language") != Some("elixir") {
            continue;
        }
        let Some(uses) = node.properties.get_string("annotation_uses") else { continue };
        let uses: Vec<Value> = serde_json::from_str(uses).unwrap_or_default();
        for u in uses {
            let Some(target) = u["target"].as_str() else { continue };
            let Some(module) = unique_module(target) else { continue };
            if module == id {
                continue;
            }
            let entry = edges.entry((id, module)).or_insert_with(|| (target.to_owned(), Default::default()));
            entry.1.insert(u["element"].as_str().unwrap_or("").to_owned());
        }
    }
    for ((source, target), (binding, elements)) in edges {
        let props = PropertyMap::new()
            .with("resolver", RESOLVER)
            .with("resolved_by", "elixir_annotation")
            .with("resolution_status", "resolved_static")
            .with("binding", binding)
            .with("annotated_elements", elements.into_iter().collect::<Vec<String>>());
        let _ = graph.add_edge(source, target, EdgeType::References, props);
    }
}

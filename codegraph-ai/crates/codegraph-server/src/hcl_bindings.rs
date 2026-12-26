// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Terraform addresses. The
//! `.tf` files of one directory are one module: a traversal left `module_scope` resolves
//! with the rules of Terraform's `addrs.ParseRef` (`var.N`, `local.N`, `module.N`,
//! `data.T.N`, `ephemeral.T.N`, otherwise the managed resource `T.N`) to the unique entity
//! with that address in the directory; `module.N.O` also reaches `output "O"` of a module
//! called with a local `source`. Missing addresses stay `undeclared`.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

fn directory(path: &str) -> PathBuf {
    Path::new(path).parent().map(Path::to_path_buf).unwrap_or_default()
}

/// `a/b/../c` → `a/c` without touching the file system.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// The address a traversal names, if it is a valid reference.
fn address(name: &str, steps: &[String]) -> Option<String> {
    let attr = |i: usize| steps.get(i).and_then(|s| s.strip_prefix('.')).map(str::to_owned);
    match name {
        "var" | "local" | "module" => Some(format!("{name}.{}", attr(0)?)),
        "data" | "ephemeral" => Some(format!("{name}.{}.{}", attr(0)?, attr(1)?)),
        _ => Some(format!("{name}.{}", attr(0)?)),
    }
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let mut entities: HashMap<(PathBuf, String), Vec<NodeId>> = HashMap::new();
    let mut sources: HashMap<NodeId, String> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if node.node_type != NodeType::Function || p.get_string("language") != Some("hcl") {
            continue;
        }
        let (Some(path), Some(address)) = (p.get_string("path"), p.get_string("hcl_address")) else { continue };
        if !path.ends_with(".tf") {
            continue;
        }
        entities.entry((normalize(&directory(path)), address.to_owned())).or_default().push(id);
        if let Some(source) = p.get_string("hcl_module_source") {
            sources.insert(id, source.to_owned());
        }
    }
    if entities.is_empty() {
        return;
    }
    let unique = |dir: &Path, address: &str| -> Result<NodeId, &'static str> {
        match entities.get(&(dir.to_path_buf(), address.to_owned())).map(Vec::as_slice) {
            Some([one]) => Ok(*one),
            Some(_) => Err("ambiguous"),
            None => Err("undeclared"),
        }
    };

    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("hcl") && n.properties.get_string("unresolved_call_sites").is_some())
        .map(|(id, _)| id)
        .collect();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let Some(path) = node.properties.get_string("path") else { continue };
        let dir = normalize(&directory(path));
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("module_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let name = site["rawCallee"].as_str().unwrap_or("").to_owned();
            let steps: Vec<String> = site["steps"].as_array().map(|v| v.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            let Some(addr) = address(&name, &steps) else {
                site["reason"] = "invalid_reference".into();
                remaining.push(site);
                continue;
            };
            let target = match unique(&dir, &addr) {
                Ok(id) => id,
                Err(reason) => {
                    site["reason"] = reason.into();
                    remaining.push(site);
                    continue;
                }
            };
            let mut targets = vec![(target, "hcl_module_v1")];
            // `module.N.O` with a local source: the output O of the called module.
            if name == "module" {
                let output = steps.get(1).and_then(|s| s.strip_prefix('.'));
                let local = sources.get(&target).filter(|s| s.starts_with("./") || s.starts_with("../"));
                if let (Some(output), Some(source)) = (output, local) {
                    if let Ok(id) = unique(&normalize(&dir.join(source)), &format!("output.{output}")) {
                        targets.push((id, "hcl_module_output_v1"));
                    }
                }
            }
            for (callee, resolver) in targets {
                let mut props = PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", resolver)
                    .with("resolved_by", resolver.trim_end_matches("_v1"))
                    .with("is_direct", "true")
                    .with("call_site_callee", site["callee"].as_str().unwrap_or("").to_owned())
                    .with("call_site_kind", "reference")
                    .with("call_site_root", name.clone())
                    .with("call_site_steps", serde_json::to_string(&steps).unwrap())
                    .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
                for (source, destination) in [("line", "call_site_line"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
                    if let Some(value) = site[source].as_i64() {
                        props = props.with(destination, value);
                    }
                }
                let _ = graph.add_edge(caller, callee, EdgeType::Calls, props);
            }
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

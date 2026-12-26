// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! / S8: compose only proven, local FastAPI router mounts.
use codegraph::{CodeGraph, NodeId};
use serde_json::json;
use std::collections::{BTreeSet, HashMap, HashSet};
use tree_sitter::Node;

fn text(n: Node, src: &[u8]) -> String {
    n.utf8_text(src).unwrap_or("").to_owned()
}
fn literal(n: Node, src: &[u8]) -> Option<String> {
    if n.kind() != "string" {
        return None;
    }
    let raw = text(n, src);
    let quote = raw.chars().next()?;
    if !['\'', '"'].contains(&quote) || !raw.ends_with(quote) || raw.len() < 2 {
        return None;
    }
    let inner = &raw[1..raw.len() - 1];
    (!inner.contains(['\\', '\'', '"']) && inner.len() <= 4096).then(|| inner.to_owned())
}
fn keyword(call: Node, name: &str, src: &[u8]) -> Option<Option<String>> {
    let args = call.child_by_field_name("arguments")?;
    let mut cursor = args.walk();
    for arg in args.named_children(&mut cursor) {
        if arg.kind() == "keyword_argument"
            && arg
                .child_by_field_name("name")
                .is_some_and(|n| text(n, src) == name)
        {
            return Some(
                arg.child_by_field_name("value")
                    .and_then(|n| literal(n, src)),
            );
        }
    }
    None
}
fn join(parts: &[&str]) -> String {
    let path = parts
        .iter()
        .map(|s| s.trim_matches('/'))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    let trailing = parts.last().is_some_and(|s| s.ends_with('/'));
    if path.is_empty() {
        if trailing {
            "/".into()
        } else {
            "".into()
        }
    } else {
        format!("/{path}{}", if trailing { "/" } else { "" })
    }
}

pub(crate) fn annotate(
    root: Node,
    src: &[u8],
    file_id: NodeId,
    graph: &mut CodeGraph,
    constructors: &HashMap<String, bool>,
) {
    let mut routers = HashMap::<String, Option<String>>::new();
    // the routers made by `FastAPI()` (roots); an `APIRouter()` is a root only once mounted
    let mut applications = HashSet::<String>::new();
    let mut mounts = Vec::<(String, String, Option<String>)>::new();
    let mut pending = vec![(root, false)];
    while let Some((node, scoped)) = pending.pop() {
        let scoped = scoped || ["function_definition", "class_definition"].contains(&node.kind());
        if !scoped && node.kind() == "assignment" {
            if let (Some(left), Some(right)) = (
                node.child_by_field_name("left"),
                node.child_by_field_name("right"),
            ) {
                if left.kind() == "identifier"
                    && right.kind() == "call"
                    && right
                        .child_by_field_name("function")
                        .is_some_and(|n| constructors.contains_key(&text(n, src)))
                {
                    let constructor = right.child_by_field_name("function").map(|n| text(n, src)).unwrap_or_default();
                    if constructors.get(&constructor) == Some(&true) {
                        applications.insert(text(left, src));
                    }
                    routers.insert(
                        text(left, src),
                        keyword(right, "prefix", src).unwrap_or(Some(String::new())),
                    );
                }
            }
        }
        if node.kind() == "call" {
            if let Some(function) = node.child_by_field_name("function") {
                if let Some(parent) = text(function, src).strip_suffix(".include_router") {
                    let child = node
                        .child_by_field_name("arguments")
                        .and_then(|args| args.named_child(0))
                        .map(|n| text(n, src));
                    if let Some(child) = child {
                        let prefix = if scoped {
                            None
                        } else {
                            keyword(node, "prefix", src).unwrap_or(Some(String::new()))
                        };
                        mounts.push((parent.to_owned(), child, prefix));
                    }
                }
            }
        }
        let mut cursor = node.walk();
        pending.extend(node.named_children(&mut cursor).map(|n| (n, scoped)));
    }
    let file_path = graph
        .get_node(file_id)
        .ok()
        .and_then(|n| n.properties.get_string("path").map(str::to_owned))
        .unwrap_or_default();
    let functions: Vec<_> = graph
        .iter_nodes()
        .filter(|(_, n)| {
            n.properties.get_string("path") == Some(file_path.as_str())
                && n.properties.get_string("route").is_some()
        })
        .map(|(id, n)| (id, n.properties.clone()))
        .collect();
    for (id, props) in functions {
        let line = props.get_int("line_start").unwrap_or(0) as usize;
        let mut receiver = None;
        let mut walk = vec![root];
        while let Some(node) = walk.pop() {
            if node.kind() == "decorated_definition" && node.end_position().row + 1 >= line {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    if child.kind() == "decorator" {
                        let raw = text(child, src);
                        let name = raw.trim_start_matches('@').split('.').next().unwrap_or("");
                        if child.start_position().row + 1 <= line && routers.contains_key(name) {
                            receiver = Some(name.to_owned());
                        }
                    }
                    if child.kind() == "function_definition"
                        && child.start_position().row + 1 == line
                    {
                        break;
                    }
                }
            }
            let mut cursor = node.walk();
            walk.extend(node.named_children(&mut cursor));
        }
        let Some(receiver) = receiver else { continue };
        let local = props.get_string("route").unwrap_or("");
        let mut paths = BTreeSet::new();
        let mut complete = true;
        let mut diagnostics = BTreeSet::new();
        let mut queue = vec![(receiver.clone(), vec![local.to_owned()], HashSet::new())];
        let mut steps = 0usize;
        while let Some((router, mut parts, mut seen)) = queue.pop() {
            steps += 1;
            if steps > 128 {
                complete = false;
                break;
            }
            if seen.len() >= 8 || !seen.insert(router.clone()) || paths.len() >= 16 {
                complete = false;
                continue;
            }
            let Some(Some(prefix)) = routers.get(&router) else {
                complete = false;
                continue;
            };
            parts.push(prefix.clone());
            let parents: Vec<_> = mounts
                .iter()
                .filter(|(_, child, _)| child == &router)
                .collect();
            if parents.is_empty() {
                // a router mounted nowhere in the file may be mounted elsewhere with a
                // prefix: the local composition is kept, the effective path is not proven
                if !applications.contains(&router) {
                    complete = false;
                    diagnostics.insert("MOUNT_OUTSIDE_FILE");
                }
                parts.reverse();
                paths.insert(join(&parts.iter().map(String::as_str).collect::<Vec<_>>()));
            }
            for (parent, _, prefix) in parents {
                let Some(prefix) = prefix else {
                    complete = false;
                    continue;
                };
                let mut extended = parts.clone();
                extended.push(prefix.clone());
                queue.push((parent.clone(), extended, seen.clone()));
            }
        }
        if !complete && diagnostics.is_empty() {
            diagnostics.insert("DYNAMIC_OR_UNRESOLVED_MOUNT");
        }
        let metadata = json!({"localPath":local,"effectivePaths":paths,"effectivePath":if complete && paths.len()==1 {paths.iter().next().cloned()} else {None},
            "complete":complete,"confidence":if complete {"static"} else {"partial_static"},"evidence":"fastapi_local_ast_v1","diagnostics":diagnostics});
        let _ =
            graph.update_node_properties(id, props.with("route_metadata", metadata.to_string()));
    }
}

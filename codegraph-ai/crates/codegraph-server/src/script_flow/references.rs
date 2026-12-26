// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! (author 2026-12-23): a repository function or method used as a value and not called at that point
//! (`xs.map(helper)`, `map(util, xs)`, `self.m` as an argument, an assignment, a default, an entry of an object) is a
//! `References` edge from the function around it to the proven target, never a `Calls` edge.
use super::eval::{Scripts, V};
use super::ir::*;
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const RESOLVER: &str = "function_value_v1";

pub(crate) type Reference = (NodeId, NodeId, u32, u32);

impl Scripts<'_> {
    /// The function values of every Python, TypeScript and JavaScript file whose language `within` accepts.
    pub(crate) fn function_values(&self, within: impl Fn(&str) -> bool) -> Vec<Reference> {
        // functions and methods by name: any other name is not evaluated
        let mut names: HashSet<&str> = HashSet::new();
        // the functions of a file by their byte range (TypeScript, JavaScript)
        let mut ranges: HashMap<&str, Vec<(u32, u32, NodeId)>> = HashMap::new();
        let mut files: Vec<(&str, NodeId)> = Vec::new();
        for (id, n) in self.graph.iter_nodes() {
            let Some(path) = n.properties.get_string("path").filter(|p| super::resolve::is_script(p)) else { continue };
            match n.node_type {
                NodeType::CodeFile if n.properties.get_string("language").is_some_and(&within) => files.push((path, id)),
                NodeType::Function => {
                    if let Some(name) = n.properties.get_string("name") {
                        names.insert(name.rsplit("::").next().unwrap_or(name).rsplit('.').next().unwrap_or(name));
                    }
                    if let (Some(start), Some(end)) = (n.properties.get_int("declaration_start_byte"), n.properties.get_int("declaration_end_byte")) {
                        ranges.entry(path).or_default().push((start as u32, end as u32, id));
                    }
                }
                _ => {}
            }
        }
        files.sort_unstable();
        let mut out = Vec::new();
        for (path, file) in files {
            if crate::index_operation::quiesce_pending() {
                break;
            }
            let Some(unit) = self.unit(path) else { continue };
            let mut seen: HashSet<(NodeId, u32)> = HashSet::new();
            for (e, func) in &unit.values {
                let named = match &unit.expr(*e).kind {
                    // the name an import or a pattern gives may differ from the function's
                    E::Name(name) => names.contains(name.as_str()) || unit.scopes[0].binds.get(name).is_some_and(|b| b.iter().any(|b| matches!(b.kind, B::Import { .. }))),
                    E::Attr(_, name) => names.contains(name.as_str()),
                    _ => false,
                };
                if !named {
                    continue;
                }
                let Some(target) = self.function_named(&unit, *e) else { continue };
                let pos = unit.expr(*e).pos;
                if !seen.insert((target, pos)) {
                    continue;
                }
                let source = if unit.lang == Lang::Python {
                    self.enclosing(&unit, *func)
                } else {
                    ranges.get(path).and_then(|all| all.iter().filter(|(s, e, _)| *s <= pos && pos < *e).min_by_key(|(s, e, id)| (e - s, *id)).map(|r| r.2))
                };
                let (line, column) = unit.place(pos);
                out.push((source.unwrap_or(file), target, line, column));
            }
        }
        out
    }

    /// The function a name or an attribute denotes where it is defined, never one a variable holds.
    fn function_named(&self, unit: &Rc<Unit>, e: ExprId) -> Option<NodeId> {
        self.begin();
        let node = match self.ex(unit, e, &None) {
            V::Func(f) if f.direct => self.function_node(&f),
            _ => None,
        };
        node.filter(|_| !self.exhausted())
    }

    /// The nearest function with a node (a `lambda` has none).
    fn enclosing(&self, unit: &Rc<Unit>, func: Option<FuncId>) -> Option<NodeId> {
        let mut scope = Some(unit.func(func?).scope);
        while let Some(s) = scope {
            if let ScopeKind::Func(f) = unit.scopes[s as usize].kind {
                if let Some(id) = self.node_of(unit, f) {
                    return Some(id);
                }
            }
            scope = unit.scopes[s as usize].parent;
        }
        None
    }
}

/// Replaces the edges of the languages `within` accepts with `references`.
pub(crate) fn relink(graph: &mut CodeGraph, references: Vec<Reference>, within: impl Fn(&str) -> bool) {
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER))
        .filter(|(_, e)| graph.get_node(e.source_id).ok().and_then(|n| n.properties.get_string("language")).is_some_and(&within))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    for (source, target, line, column) in references {
        let props = PropertyMap::new()
            .with("reference_kind", "function_value")
            .with("resolver", RESOLVER)
            .with("resolution_status", "resolved_static")
            .with("resolver_evidence_version", 1i64)
            .with("line", i64::from(line))
            .with("column", i64::from(column));
        let _ = graph.add_edge(source, target, EdgeType::References, props);
    }
}

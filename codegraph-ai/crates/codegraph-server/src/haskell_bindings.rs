// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Haskell cross-file
//! evidence. A site the file left `imported` (a name neither local nor of the module, or
//! qualified by another module) resolves through the imports of its module: the imports
//! of repository modules that bring the name into scope (unqualified, or with the
//! qualifier as module name or alias) under their import lists, from the exported
//! entities of the module (export list with re-exports, or every top-level entity).
//! Haskell rejects ambiguous references, so a unique entity is the one the compiler
//! uses; a name no repository import provides is external.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// An exported entity: a binding or type node, or a record field or data constructor
/// (index into the names) of a type node.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Entity {
    Node(NodeId),
    Field(NodeId, usize),
    Con(NodeId, usize),
}

#[derive(Default)]
struct Module {
    exports: Option<Vec<Value>>,
    imports: Vec<Value>,
    /// Own top-level entities.
    own: Vec<Exported>,
}

/// (name, entity, is a type, owner type or class of a field or method).
type Exported = (String, Entity, bool, Option<NodeId>);

struct Ctx {
    modules: HashMap<NodeId, Module>,
    by_name: HashMap<String, Vec<NodeId>>,
    exports: HashMap<NodeId, Vec<Exported>>,
    in_progress: HashSet<NodeId>,
}

fn s<'v>(v: &'v Value, k: &str) -> Option<&'v str> {
    v.get(k).and_then(Value::as_str)
}

impl Ctx {
    fn module(&self, name: &str) -> Option<NodeId> {
        match self.by_name.get(name).map(Vec::as_slice) {
            Some([one]) => Some(*one),
            _ => None,
        }
    }

    /// Entities an import brings into scope (repository modules only).
    fn import_set(&mut self, import: &Value) -> Vec<Exported> {
        let Some(target) = s(import, "module").and_then(|m| self.module(m)) else { return Vec::new() };
        let exported = self.exports_of(target);
        let Some(items) = import.get("items").and_then(Value::as_array) else { return exported };
        let hiding = import.get("hiding").and_then(Value::as_bool).unwrap_or(false);
        let selected = |e: &Exported| -> bool {
            items.iter().any(|item| item_selects(item, e, &exported, hiding))
        };
        exported.iter().filter(|e| selected(e) != hiding).cloned().collect()
    }

    /// Entities a module exports.
    fn exports_of(&mut self, module: NodeId) -> Vec<Exported> {
        if let Some(done) = self.exports.get(&module) {
            return done.clone();
        }
        if !self.in_progress.insert(module) {
            return Vec::new(); // import cycle (hs-boot): no evidence
        }
        let (exports, own, imports) = {
            let m = &self.modules[&module];
            (m.exports.clone(), m.own.clone(), m.imports.clone())
        };
        let mut result = Vec::new();
        match exports {
            None => result = own.clone(),
            Some(items) => {
                let module_name = self.module_name(module);
                for item in &items {
                    let qualifier = s(item, "qualifier");
                    match s(item, "kind") {
                        Some("module") => {
                            let q = s(item, "name").unwrap_or("");
                            if q == module_name {
                                result.extend(own.iter().cloned());
                            }
                            for import in imports.iter().filter(|i| !i.get("qualified").and_then(Value::as_bool).unwrap_or(false)) {
                                if import_qualifier(import) == q {
                                    result.extend(self.import_set(import));
                                }
                            }
                        }
                        Some(kind) => {
                            // Entities in scope under the item's name.
                            let mut scope: Vec<Exported> = Vec::new();
                            if qualifier.is_none_or(|q| q == module_name) {
                                scope.extend(own.iter().cloned());
                            }
                            for import in &imports {
                                let qualified = import.get("qualified").and_then(Value::as_bool).unwrap_or(false);
                                let visible = match qualifier {
                                    None => !qualified,
                                    Some(q) => import_qualifier(import) == q,
                                };
                                if visible {
                                    scope.extend(self.import_set(import));
                                }
                            }
                            let name = s(item, "name").unwrap_or("");
                            let want_type = kind == "type";
                            let heads: Vec<_> = scope.iter().filter(|e| e.0 == name && e.2 == want_type).cloned().collect();
                            for head in heads {
                                result.push(head.clone());
                                let Entity::Node(owner) = head.1 else { continue };
                                let all = item.get("all").and_then(Value::as_bool).unwrap_or(false);
                                let subs: Vec<&str> = item.get("subs").and_then(Value::as_array).map(|v| v.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                                for sub in scope.iter().filter(|e| e.3 == Some(owner)) {
                                    if all || subs.contains(&sub.0.as_str()) {
                                        result.push(sub.clone());
                                    }
                                }
                            }
                        }
                        None => {}
                    }
                }
            }
        }
        let mut seen = HashSet::new();
        result.retain(|e| seen.insert((e.0.clone(), e.1)));
        self.in_progress.remove(&module);
        self.exports.insert(module, result.clone());
        result
    }

    fn module_name(&self, module: NodeId) -> String {
        self.by_name.iter().find(|(_, ids)| ids.contains(&module)).map(|(n, _)| n.clone()).unwrap_or_default()
    }
}

fn import_qualifier(import: &Value) -> &str {
    s(import, "alias").or_else(|| s(import, "module")).unwrap_or("")
}

/// Does an import-list item name the entity? (`x`, `T`, `T(..)`, `T(a, b)`.)
fn item_selects(item: &Value, e: &Exported, exported: &[Exported], hiding: bool) -> bool {
    let name = s(item, "name").unwrap_or("");
    match s(item, "kind") {
        Some("var") => !e.2 && e.0 == name,
        Some("type") => {
            // `hiding (C)` also hides a data constructor C.
            if e.0 == name && (e.2 || (hiding && matches!(e.1, Entity::Con(..)))) {
                return true;
            }
            // Subordinates of the named type.
            let Some(owner) = e.3 else { return false };
            let owner_named = exported.iter().any(|t| t.2 && t.0 == name && t.1 == Entity::Node(owner));
            if !owner_named {
                return false;
            }
            let all = item.get("all").and_then(Value::as_bool).unwrap_or(false);
            all || item.get("subs").and_then(Value::as_array).is_some_and(|v| v.iter().any(|x| x.as_str() == Some(e.0.as_str())))
        }
        _ => false,
    }
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let mut modules: HashMap<NodeId, Module> = HashMap::new();
    let mut by_name: HashMap<String, Vec<NodeId>> = HashMap::new();
    let mut by_path: HashMap<String, NodeId> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if node.node_type == NodeType::Class && p.get_string("language") == Some("haskell") && p.get_string("haskell_kind") == Some("module") {
            let module = Module {
                exports: p.get_string("haskell_exports").and_then(|e| serde_json::from_str(e).ok()),
                imports: p.get_string("haskell_imports").and_then(|e| serde_json::from_str(e).ok()).unwrap_or_default(),
                own: Vec::new(),
            };
            modules.insert(id, module);
            by_name.entry(p.get_string("name").unwrap_or("").to_owned()).or_default().push(id);
            by_path.insert(p.get_string("path").unwrap_or("").to_owned(), id);
        }
    }
    if modules.is_empty() {
        return;
    }
    // Own top-level entities of each module.
    let mut names: Vec<String> = Vec::new();
    let mut constructor_fields: HashMap<(NodeId, String), Vec<String>> = HashMap::new();
    let contains: Vec<(NodeId, NodeId)> = graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Contains).map(|(_, e)| (e.source_id, e.target_id)).collect();
    let children: HashMap<NodeId, Vec<NodeId>> = contains.iter().fold(HashMap::new(), |mut m, (a, b)| {
        m.entry(*a).or_default().push(*b);
        m
    });
    for (&module, m) in modules.iter_mut() {
        for &child in children.get(&module).map(Vec::as_slice).unwrap_or(&[]) {
            let Ok(node) = graph.get_node(child) else { continue };
            let p = &node.properties;
            let name = p.get_string("name").unwrap_or("").to_owned();
            match p.get_string("haskell_kind") {
                Some("value") => m.own.push((name, Entity::Node(child), false, None)),
                Some("class") => {
                    m.own.push((name, Entity::Node(child), true, None));
                    for &method in children.get(&child).map(Vec::as_slice).unwrap_or(&[]) {
                        let Ok(mn) = graph.get_node(method) else { continue };
                        if mn.properties.get_string("haskell_kind") == Some("class_method") {
                            m.own.push((mn.properties.get_string("name").unwrap_or("").to_owned(), Entity::Node(method), false, Some(child)));
                        }
                    }
                }
                Some("data" | "newtype") => {
                    m.own.push((name, Entity::Node(child), true, None));
                    for f in p.get_string_list_compat("haskell_fields").unwrap_or_default() {
                        names.push(f.clone());
                        m.own.push((f, Entity::Field(child, names.len() - 1), false, Some(child)));
                    }
                    for c in p.get_string_list_compat("haskell_constructors").unwrap_or_default() {
                        names.push(c.clone());
                        m.own.push((c, Entity::Con(child, names.len() - 1), false, Some(child)));
                    }
                    let per: HashMap<String, Vec<String>> =
                        p.get_string("haskell_constructor_fields").and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default();
                    for (c, f) in per {
                        constructor_fields.insert((child, c), f);
                    }
                }
                Some("type" | "family") => m.own.push((name, Entity::Node(child), true, None)),
                _ => {}
            }
        }
    }
    let mut ctx = Ctx { modules, by_name, exports: HashMap::new(), in_progress: HashSet::new() };
    let module_ids: Vec<NodeId> = ctx.modules.keys().copied().collect();
    let mut scopes: HashMap<NodeId, Vec<(Value, Vec<Exported>)>> = HashMap::new();
    for module in module_ids {
        let imports = ctx.modules[&module].imports.clone();
        let sets = imports.into_iter().map(|i| {
            let set = ctx.import_set(&i);
            (i, set)
        });
        scopes.insert(module, sets.collect());
    }

    // Entities named `name` in scope in `module` (unqualified, or through the qualifier).
    let in_scope = |module: NodeId, name: &str, qualifier: Option<&str>, wanted: &dyn Fn(&Entity) -> bool| -> (Vec<Entity>, bool) {
        let mut found: Vec<Entity> = Vec::new();
        let mut opaque = false; // an import of a module name the repository defines twice
        for (import, set) in &scopes[&module] {
            let qualified = import.get("qualified").and_then(Value::as_bool).unwrap_or(false);
            let visible = match qualifier {
                None => !qualified,
                Some(q) => import_qualifier(import) == q,
            };
            if !visible {
                continue;
            }
            if s(import, "module").is_some_and(|m| ctx.by_name.get(m).is_some_and(|v| v.len() > 1)) {
                opaque = true;
            }
            for e in set.iter().filter(|e| !e.2 && e.0 == name && wanted(&e.1)) {
                if !found.contains(&e.1) {
                    found.push(e.1);
                }
            }
        }
        (found, opaque)
    };
    let value = |e: &Entity| !matches!(e, Entity::Con(..));
    // another branch of the preprocessor defines the name too
    let alternatives: HashSet<NodeId> = graph.iter_nodes().filter(|(_, n)| n.properties.get_bool("haskell_alternative") == Some(true)).map(|(id, _)| id).collect();
    // A name brought into scope by imports: Ok(node) or the reason it stays open.
    let imported = |module: NodeId, name: &str, qualifier: Option<&str>| -> Result<NodeId, &'static str> {
        let (found, opaque) = in_scope(module, name, qualifier, &value);
        match found.as_slice() {
            [Entity::Node(id)] if alternatives.contains(id) => Err("ambiguous"),
            [Entity::Node(id)] => Ok(*id),
            [Entity::Field(..)] => Err("record_field"),
            [] if opaque => Err("module_not_unique"),
            [] => Err("external"),
            _ => Err("ambiguous"),
        }
    };
    // `C{..}` patterns around a site: Some(true) when a field of C binds the name,
    // Some(false) when none does, None when a constructor is not provable.
    let wildcard_binds = |module: NodeId, name: &str, wildcards: &[Value]| -> Option<bool> {
        for w in wildcards {
            let written = w.as_str().unwrap_or("");
            let (qualifier, constructor) = match written.rfind('.') {
                Some(i) if written[..i].chars().next().is_some_and(char::is_uppercase) => (Some(&written[..i]), &written[i + 1..]),
                _ => (None, written),
            };
            let own = ctx.modules[&module].own.iter().filter(|e| e.0 == constructor && matches!(e.1, Entity::Con(..))).map(|e| e.1);
            let mut cons: Vec<Entity> = if qualifier.is_none() { own.collect() } else { Vec::new() };
            for e in in_scope(module, constructor, qualifier, &|e: &Entity| matches!(e, Entity::Con(..))).0 {
                if !cons.contains(&e) {
                    cons.push(e);
                }
            }
            let [Entity::Con(owner, _)] = cons.as_slice() else { return None };
            let fields = constructor_fields.get(&(*owner, constructor.to_owned()))?;
            // The field must be in scope (qualified or not) to be bound.
            let visible = ctx.modules[&module].own.iter().any(|e| e.0 == name && matches!(e.1, Entity::Field(t, _) if t == *owner))
                || scopes[&module].iter().any(|(_, set)| set.iter().any(|e| e.0 == name && matches!(e.1, Entity::Field(t, _) if t == *owner)));
            if fields.iter().any(|f| f == name) && visible {
                return Some(true);
            }
        }
        Some(false)
    };

    // a derived class ⇒ `References` type → the unique repository class of that
    // name in scope (the module's own classes, unqualified; the imports, with the qualifier); recomputed every pass.
    {
        const RESOLVER: &str = "haskell_annotation_v1";
        let stale: Vec<_> = graph.iter_edges().filter(|(_, e)| e.properties.get_string("resolver") == Some(RESOLVER)).map(|(id, _)| id).collect();
        for id in stale {
            let _ = graph.delete_edge(id);
        }
        let is_class = |id: NodeId| graph.get_node(id).is_ok_and(|n| n.properties.get_string("haskell_kind") == Some("class"));
        let mut edges = Vec::new();
        for (id, node) in graph.iter_nodes() {
            if node.properties.get_string("language") != Some("haskell") {
                continue;
            }
            let Some(uses) = node.properties.get_string("annotation_uses") else { continue };
            let Some(&module) = node.properties.get_string("path").and_then(|p| by_path.get(p)) else { continue };
            for u in serde_json::from_str::<Vec<Value>>(uses).unwrap_or_default() {
                if u["kind"].as_str() != Some("deriving") {
                    continue;
                }
                let written = u["annotation"].as_str().unwrap_or("");
                let (qualifier, name) = match written.rfind('.') {
                    Some(i) => (Some(&written[..i]), &written[i + 1..]),
                    None => (None, written),
                };
                let mut found: Vec<NodeId> = Vec::new();
                if qualifier.is_none() {
                    found.extend(ctx.modules[&module].own.iter().filter(|e| e.2 && e.0 == name).filter_map(|e| match e.1 {
                        Entity::Node(n) => Some(n),
                        _ => None,
                    }));
                }
                for (import, set) in &scopes[&module] {
                    let qualified = import.get("qualified").and_then(Value::as_bool).unwrap_or(false);
                    let visible = match qualifier {
                        None => !qualified,
                        Some(q) => import_qualifier(import) == q,
                    };
                    if visible {
                        found.extend(set.iter().filter(|e| e.2 && e.0 == name).filter_map(|e| match e.1 {
                            Entity::Node(n) => Some(n),
                            _ => None,
                        }));
                    }
                }
                found.sort();
                found.dedup();
                if let [class] = found.as_slice() {
                    if is_class(*class) {
                        edges.push((id, *class, written.to_owned()));
                    }
                }
            }
        }
        edges.sort();
        edges.dedup();
        for (source, target, binding) in edges {
            let props = PropertyMap::new()
                .with("resolver", RESOLVER)
                .with("resolved_by", "haskell_annotation")
                .with("resolution_status", "resolved_static")
                .with("binding", binding)
                .with("annotated_elements", vec!["type".to_owned()]);
            let _ = graph.add_edge(source, target, EdgeType::References, props);
        }
    }

    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("haskell") && n.properties.get_string("unresolved_call_sites").is_some())
        .map(|(id, _)| id)
        .collect();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let Some(&module) = node.properties.get_string("path").and_then(|p| by_path.get(p)) else { continue };
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            let name = site["rawCallee"].as_str().unwrap_or("").to_owned();
            let qualifier = site["qualifier"].as_str().map(str::to_owned);
            let outcome: Result<(NodeId, &'static str), &'static str> = match site["reason"].as_str() {
                Some("imported") => imported(module, &name, qualifier.as_deref()).map(|id| (id, "haskell_import_v1")),
                Some("record_wildcard") => {
                    let wildcards = site["wildcards"].as_array().cloned().unwrap_or_default();
                    match wildcard_binds(module, &name, &wildcards) {
                        None => Err("record_wildcard"),
                        Some(true) => Err("local_variable"),
                        Some(false) => {
                            let fallback = &site["fallback"];
                            match (fallback["node"].as_u64(), fallback["reason"].as_str()) {
                                (Some(id), _) => Ok((id, if fallback["local"].as_bool() == Some(true) { "haskell_local_v1" } else { "haskell_module_v1" })),
                                (None, Some("imported")) => imported(module, &name, qualifier.as_deref()).map(|id| (id, "haskell_import_v1")),
                                (None, Some("local_variable")) => Err("local_variable"),
                                (None, Some("record_field")) => Err("record_field"),
                                (None, Some("pattern_binding")) => Err("pattern_binding"),
                                (None, Some("ambiguous")) => Err("ambiguous"),
                                _ => Err("record_wildcard"),
                            }
                        }
                    }
                }
                _ => {
                    remaining.push(site);
                    continue;
                }
            };
            changed = true;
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
                .with("call_site_kind", site["kind"].as_str().unwrap_or("").to_owned())
                .with("call_site_arity", site["arity"].as_i64().unwrap_or(0))
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            if let Some(q) = qualifier {
                props = props.with("call_site_qualifier", q);
            }
            for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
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

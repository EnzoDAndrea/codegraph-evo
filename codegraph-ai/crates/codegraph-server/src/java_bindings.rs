// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! a same-class Java call with arguments
//! (`m(a)` / `this.m(a)`) that the per-file resolver leaves `inherited_binding_unproven` resolves to the method
//! the class alone selects when no supertype can declare that name: every supertype, transitively, is either a
//! repository type that does not declare it or a type of a closed JDK list whose public methods are known, and
//! the name is not one of `Object`, `Enum` or `Record`. Supertype names are resolved as the compiler does
//! (same file, single-type imports, package, on-demand imports and `java.lang`); any doubt keeps the site open.
//! The pass is idempotent: its edges carry the site and are reverted before every recomputation.
//!
//! - `interface I extends J, K` gives `Extends` I→J/K for every name the
//!   classification proves to be a unique repository Interface (resolver `java_interface_extends_v1`).
//! - a same-class call of an `Object`/`Enum`/`Record` method name the class
//!   does not declare, in a hierarchy whose supertypes are repository types not declaring it or closed-list JDK
//!   types, is declared `external_jdk` with its JDK type; never an edge. Both are recomputed on every pass.
//!
//! an anonymous class body has the
//! hierarchy of its written type, an enum constant body the one of its enum (`ownerParent` of the site), for both.
//!
//! `x.m(…)` with `x` a variable of a
//! declared class type (`receiverType` of the site) resolves to the unique `m` of that type and its known
//! supertypes (resolver `java_receiver_type_v1`, see `receiver_types`).
//! with an open hierarchy (an external supertype) the only `m` the type itself
//! declares is still the target (`own_method`); sites in lambda bodies carry
//! `receiverType` too (codegraph-java evidence).
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};

const RESOLVER: &str = "java_closed_hierarchy_v1";
const EXTENDS_RESOLVER: &str = "java_interface_extends_v1";
const CLASS_SUPERTYPE_RESOLVER: &str = "java_class_supertype_v1";
const ANNOTATION_RESOLVER: &str = "java_annotation_v1";
/// `java.lang` annotations a simple name denotes without an import
const JAVA_LANG_ANNOTATIONS: &[&str] = &["Override", "Deprecated", "SuppressWarnings", "FunctionalInterface", "SafeVarargs"];
const EXTERNAL_JDK: &str = "external_jdk";

/// the public or protected instance methods of `Object`.
const OBJECT: &[&str] = &["equals", "hashCode", "toString", "getClass", "notify", "notifyAll", "wait", "clone", "finalize"];
/// What `Enum` declares or overrides (with the `values`/`valueOf` every enum has implicitly).
const ENUM: &[&str] = &[
    "equals", "hashCode", "toString", "clone", "finalize", "name", "ordinal", "compareTo", "getDeclaringClass",
    "describeConstable", "valueOf", "values",
];
/// What `Record` declares.
const RECORD: &[&str] = &["equals", "hashCode", "toString"];

/// The JDK type a type of this kind inherits `name` from, if it is in the closed lists.
fn jdk_type(kind: &str, name: &str) -> Option<&'static str> {
    match kind {
        "enum" if ENUM.contains(&name) => Some("java.lang.Enum"),
        "record" if RECORD.contains(&name) => Some("java.lang.Record"),
        _ if OBJECT.contains(&name) => Some("java.lang.Object"),
        _ => None,
    }
}

/// Methods every class or interface has (`Object`) and every enum or record inherits.
const UNIVERSAL: &[&str] = &[
    "equals", "hashCode", "toString", "getClass", "notify", "notifyAll", "wait", "clone", "finalize", "name", "ordinal",
    "compareTo", "getDeclaringClass", "valueOf", "values", "describeConstable",
];

/// `java.util.Map` (abstract and default methods) and what `java.util.AbstractMap` adds
/// (`clone` is protected, the rest is `Object`'s); static interface methods (`of`, `entry`, `copyOf`) are not inherited.
const MAP: &[&str] = &[
    "size", "isEmpty", "containsKey", "containsValue", "get", "put", "remove", "putAll", "clear", "keySet", "values",
    "entrySet", "equals", "hashCode", "getOrDefault", "forEach", "replaceAll", "putIfAbsent", "replace",
    "computeIfAbsent", "computeIfPresent", "compute", "merge", "toString", "clone",
];

const THROWABLE: &[&str] = &[
    "getMessage", "getLocalizedMessage", "getCause", "initCause", "toString", "printStackTrace", "fillInStackTrace",
    "getStackTrace", "setStackTrace", "addSuppressed", "getSuppressed",
];

/// The closed list of JDK supertypes with every public or protected instance method they declare or inherit
/// (besides `Object`'s).
fn jdk(fqn: &str) -> Option<(&'static str, &'static [&'static str])> {
    const TYPES: &[&str] = &[
        "java.lang.Object", "java.lang.Cloneable", "java.io.Serializable", "java.lang.Comparable", "java.lang.Runnable",
        "java.lang.AutoCloseable", "java.io.Closeable", "java.io.Flushable", "java.lang.Iterable",
        "java.util.concurrent.Callable", "java.lang.reflect.Type", "java.lang.reflect.ParameterizedType",
        "java.lang.reflect.GenericArrayType", "java.lang.reflect.WildcardType", "java.lang.Throwable",
        "java.lang.Exception", "java.lang.RuntimeException", "java.lang.Error", "java.lang.IllegalArgumentException",
        "java.lang.IllegalStateException", "java.lang.UnsupportedOperationException", "java.io.IOException", "java.util.Map", "java.util.AbstractMap",
    ];
    let name = TYPES.iter().find(|t| **t == fqn)?;
    jdk_methods(fqn).map(|m| (*name, m))
}

fn jdk_methods(fqn: &str) -> Option<&'static [&'static str]> {
    Some(match fqn {
        "java.lang.Object" | "java.lang.Cloneable" | "java.io.Serializable" => &[],
        "java.lang.Comparable" => &["compareTo"],
        "java.lang.Runnable" => &["run"],
        "java.lang.AutoCloseable" | "java.io.Closeable" => &["close"],
        "java.io.Flushable" => &["flush"],
        "java.lang.Iterable" => &["iterator", "forEach", "spliterator"],
        "java.util.concurrent.Callable" => &["call"],
        "java.lang.reflect.Type" => &["getTypeName"],
        "java.lang.reflect.ParameterizedType" => &["getActualTypeArguments", "getRawType", "getOwnerType", "getTypeName"],
        "java.lang.reflect.GenericArrayType" => &["getGenericComponentType", "getTypeName"],
        "java.lang.reflect.WildcardType" => &["getUpperBounds", "getLowerBounds", "getTypeName"],
        "java.lang.Throwable" | "java.lang.Exception" | "java.lang.RuntimeException" | "java.lang.Error"
        | "java.lang.IllegalArgumentException" | "java.lang.IllegalStateException"
        | "java.lang.UnsupportedOperationException" | "java.io.IOException" => THROWABLE,
        "java.util.Map" | "java.util.AbstractMap" => MAP,
        _ => return None,
    })
}

struct Type {
    path: String,
    simple: String,
    supers: Vec<String>,
    nested: bool,
    methods: HashSet<String>,
}

#[derive(Default)]
struct File {
    package: String,
    single: Vec<String>,
    star: Vec<String>,
}

enum Super {
    Repo(NodeId),
    Jdk(&'static str, &'static [&'static str]),
    Unknown,
}

struct Tables {
    types: HashMap<NodeId, Type>,
    by_fqn: HashMap<String, Vec<NodeId>>,
    files: HashMap<String, File>,
}

impl Tables {
    fn fqn(&self, fqn: &str) -> Option<Super> {
        if let Some((name, methods)) = jdk(fqn) {
            return Some(Super::Jdk(name, methods));
        }
        match self.by_fqn.get(fqn).map(Vec::as_slice) {
            Some([id]) => Some(Super::Repo(*id)),
            Some(_) => Some(Super::Unknown),
            None => None,
        }
    }

    /// What the supertype `text`, written in the header of `from`, denotes.
    fn classify(&self, from: &Type, text: &str) -> Super {
        let mut name = String::new();
        let mut depth = 0usize;
        for c in text.chars() {
            match c {
                '<' => depth += 1,
                '>' => depth = depth.saturating_sub(1),
                _ if depth == 0 && !c.is_whitespace() => name.push(c),
                _ => {}
            }
        }
        if name.is_empty() || name.starts_with('.') || name.ends_with('.') {
            return Super::Unknown;
        }
        if name.contains('.') {
            return self.fqn(&name).unwrap_or(Super::Unknown);
        }
        // a member type named so may be in scope (enclosing or inherited): undecidable here
        if from.nested && self.types.values().any(|t| t.nested && t.simple == name) {
            return Super::Unknown;
        }
        let same_file: Vec<NodeId> =
            self.types.iter().filter(|(_, t)| t.path == from.path && !t.nested && t.simple == name).map(|(id, _)| *id).collect();
        match same_file.as_slice() {
            [id] => return Super::Repo(*id),
            [_, _, ..] => return Super::Unknown,
            [] => {}
        }
        let file = self.files.get(&from.path);
        let suffix = format!(".{name}");
        let single: Vec<&String> = file.map(|f| f.single.iter().filter(|i| i.ends_with(&suffix)).collect()).unwrap_or_default();
        match single.as_slice() {
            [one] => return self.fqn(one).unwrap_or(Super::Unknown),
            [_, _, ..] => return Super::Unknown,
            [] => {}
        }
        let package = file.map(|f| f.package.as_str()).unwrap_or("");
        let local = if package.is_empty() { name.clone() } else { format!("{package}.{name}") };
        if let Some(found) = self.fqn(&local) {
            return found;
        }
        // on-demand imports and `java.lang`: legal code has exactly one provider
        let mut packages = vec!["java.lang".to_owned()];
        packages.extend(file.map(|f| f.star.clone()).unwrap_or_default());
        let providers: Vec<Super> = packages.iter().filter_map(|p| self.fqn(&format!("{p}.{name}"))).collect();
        match providers.len() {
            1 => providers.into_iter().next().unwrap(),
            _ => Super::Unknown,
        }
    }

    /// The classified supertypes of a repository type.
    fn supers(&self, class: NodeId) -> Vec<Super> {
        let from = &self.types[&class];
        from.supers.iter().map(|text| self.classify(from, text)).collect()
    }

    /// the only supertype of an anonymous class body (its written type, classified
    /// as from a nested type of `path`) or of an enum constant body (its enum); None when the enum has no node.
    fn parent_supers(&self, path: &str, parent: &Value, types: &HashMap<(String, i64), NodeId>) -> Option<Vec<Super>> {
        match parent["kind"].as_str()? {
            "anonymous" => {
                let body = Type { path: path.to_owned(), simple: String::new(), supers: Vec::new(), nested: true, methods: HashSet::new() };
                Some(vec![self.classify(&body, parent["superType"].as_str()?)])
            }
            "enum_constant" => Some(vec![Super::Repo(*types.get(&(path.to_owned(), parent["enumStart"].as_i64()?))?)]),
            _ => None,
        }
    }

    /// No supertype of `class`, transitively, can declare `name`.
    fn closed(&self, class: NodeId, name: &str, seen: &mut HashSet<NodeId>) -> bool {
        self.closed_supers(Some(class), self.supers(class), name, seen)
    }

    /// No supertype in `supers` (of `class`, None for a body without type node), transitively, can declare `name`.
    fn closed_supers(&self, class: Option<NodeId>, supers: Vec<Super>, name: &str, seen: &mut HashSet<NodeId>) -> bool {
        supers.into_iter().all(|found| match found {
            Super::Jdk(_, methods) => !methods.contains(&name),
            Super::Repo(id) if Some(id) == class => false,
            Super::Repo(id) => {
                if !seen.insert(id) {
                    return true;
                }
                !self.types[&id].methods.contains(name) && self.closed(id, name, seen)
            }
            Super::Unknown => false,
        })
    }

    /// the closed-list JDK supertypes of `class` that declare `name`, when no repository
    /// supertype declares it and every supertype is known (None otherwise).
    fn jdk_providers(&self, class: NodeId, name: &str, seen: &mut HashSet<NodeId>, out: &mut BTreeSet<&'static str>) -> Option<()> {
        self.jdk_providers_of(Some(class), self.supers(class), name, seen, out)
    }

    /// `jdk_providers` for the supertypes `supers` of `class` (None: a body without type node).
    fn jdk_providers_of(
        &self,
        class: Option<NodeId>,
        supers: Vec<Super>,
        name: &str,
        seen: &mut HashSet<NodeId>,
        out: &mut BTreeSet<&'static str>,
    ) -> Option<()> {
        for found in supers {
            match found {
                Super::Jdk(fqn, methods) => {
                    if methods.contains(&name) {
                        out.insert(fqn);
                    }
                }
                Super::Repo(id) if Some(id) == class => return None,
                Super::Repo(id) => {
                    if !seen.insert(id) {
                        continue;
                    }
                    if self.types[&id].methods.contains(name) {
                        return None;
                    }
                    self.jdk_providers(id, name, seen, out)?;
                }
                Super::Unknown => return None,
            }
        }
        Some(())
    }
}

fn tables(graph: &CodeGraph) -> Tables {
    let java = |n: &codegraph::Node| n.properties.get_string("language") == Some("java");
    let mut t = Tables { types: HashMap::new(), by_fqn: HashMap::new(), files: HashMap::new() };
    for (id, n) in graph.iter_nodes() {
        let p = &n.properties;
        match n.node_type {
            NodeType::CodeFile if java(n) => {
                let path = p.get_string("path").unwrap_or("").to_owned();
                let file = File { package: p.get_string("java_package").unwrap_or("").to_owned(), ..Default::default() };
                t.files.insert(path, file);
            }
            NodeType::Class | NodeType::Interface if p.get_int("java_type_start").is_some() => {
                let name = p.get_string("name").unwrap_or("").to_owned();
                let simple = name.rsplit('.').next().unwrap_or("").to_owned();
                let mut methods: HashSet<String> = p.get_string_list_compat("required_methods").unwrap_or_default().into_iter().collect();
                if let Ok(neighbors) = graph.get_neighbors(id, codegraph::Direction::Outgoing) {
                    for member in neighbors {
                        if let Ok(m) = graph.get_node(member) {
                            if m.node_type == NodeType::Function {
                                methods.insert(m.properties.get_string("name").unwrap_or("").to_owned());
                            }
                        }
                    }
                }
                t.by_fqn.entry(name).or_default().push(id);
                t.types.insert(id, Type {
                    path: p.get_string("path").unwrap_or("").to_owned(),
                    simple,
                    supers: p.get_string_list_compat("java_supertypes").unwrap_or_default(),
                    nested: p.get_bool("java_nested").unwrap_or(true),
                    methods,
                });
            }
            _ => {}
        }
    }
    for (_, edge) in graph.iter_edges() {
        if edge.edge_type != EdgeType::Imports {
            continue;
        }
        let Ok(source) = graph.get_node(edge.source_id) else { continue };
        let Some(file) = source.properties.get_string("path").and_then(|p| t.files.get_mut(p)) else { continue };
        let Ok(target) = graph.get_node(edge.target_id) else { continue };
        let name = target.properties.get_string("name").unwrap_or("").to_owned();
        if edge.properties.get_string("is_wildcard") == Some("true") {
            file.star.push(name.trim_end_matches(".*").to_owned());
        } else {
            file.single.push(name);
        }
    }
    t
}

fn names(sites: &[Value]) -> Vec<String> {
    sites.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect()
}

fn store(graph: &mut CodeGraph, id: NodeId, sites: &[Value]) {
    let Ok(node) = graph.get_node(id) else { return };
    let props = node
        .properties
        .clone()
        .with("unresolved_count", sites.len() as i64)
        .with("unresolved_calls", names(sites))
        .with("unresolved_call_sites", serde_json::to_string(sites).unwrap_or_else(|_| "[]".to_owned()));
    let _ = graph.update_node_properties(id, props);
}

fn sites_of(graph: &CodeGraph, id: NodeId) -> Vec<Value> {
    graph
        .get_node(id)
        .ok()
        .and_then(|n| n.properties.get_string("unresolved_call_sites"))
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default()
}

/// the previous pass's `external_jdk` sites get their original reason back.
fn revert_external_jdk(graph: &mut CodeGraph) {
    let declared: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| {
            n.node_type == NodeType::Function
                && n.properties.get_string("unresolved_call_sites").is_some_and(|s| s.contains(EXTERNAL_JDK))
        })
        .map(|(id, _)| id)
        .collect();
    for id in declared {
        let mut sites = sites_of(graph, id);
        for site in &mut sites {
            if site["reason"].as_str() == Some(EXTERNAL_JDK) {
                if let Some(original) = site.get("originalReason").cloned() {
                    site["reason"] = original;
                }
                if let Some(object) = site.as_object_mut() {
                    object.remove("originalReason");
                    object.remove("jdkType");
                }
            }
        }
        store(graph, id, &sites);
    }
}

/// `Extends` interface→interface for the repository superinterfaces.
fn interface_extends(graph: &mut CodeGraph, t: &Tables) {
    let mut edges = Vec::new();
    for (id, ty) in &t.types {
        if graph.get_node(*id).ok().map(|n| n.node_type) != Some(NodeType::Interface) {
            continue;
        }
        for text in &ty.supers {
            let Super::Repo(target) = t.classify(ty, text) else { continue };
            if target == *id || graph.get_node(target).ok().map(|n| n.node_type) != Some(NodeType::Interface) {
                continue;
            }
            let exists = graph.get_edges_between(*id, target).is_ok_and(|ids| {
                ids.iter().any(|e| graph.get_edge(*e).is_ok_and(|e| e.edge_type == EdgeType::Extends))
            });
            if !exists {
                edges.push((*id, target, text.clone()));
            }
        }
    }
    edges.sort();
    edges.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    for (from, to, text) in edges {
        let props = PropertyMap::new()
            .with("resolver", EXTENDS_RESOLVER)
            .with("resolved_by", EXTENDS_RESOLVER)
            .with("resolution_status", "resolved_static")
            .with("binding", text);
        let _ = graph.add_edge(from, to, EdgeType::Extends, props);
    }
}

/// `Implements` class/enum/record→interface and `Extends` class→class for the
/// supertypes written in another file that the classification proves to be a unique repository type; an
/// edge of the same type the mapper already created is never duplicated.
fn class_supertypes(graph: &mut CodeGraph, t: &Tables) {
    let mut edges = Vec::new();
    for (id, ty) in &t.types {
        let Ok(node) = graph.get_node(*id) else { continue };
        if node.node_type != NodeType::Class {
            continue;
        }
        // enums and records are `Class` nodes; only a plain class may extend a class
        let attributes = node.properties.get_string_list_compat("attributes").unwrap_or_default();
        let plain_class = !attributes.iter().any(|a| a == "enum" || a == "record");
        for text in &ty.supers {
            let Super::Repo(target) = t.classify(ty, text) else { continue };
            if target == *id {
                continue;
            }
            let edge_type = match graph.get_node(target).map(|n| n.node_type) {
                Ok(NodeType::Interface) => EdgeType::Implements,
                Ok(NodeType::Class) if plain_class => EdgeType::Extends,
                _ => continue,
            };
            let exists = graph.get_edges_between(*id, target).is_ok_and(|ids| {
                ids.iter().any(|e| graph.get_edge(*e).is_ok_and(|e| e.edge_type == edge_type))
            });
            if !exists {
                edges.push((*id, target, edge_type, text.clone()));
            }
        }
    }
    edges.sort_by(|a, b| (a.0, a.1, a.3.as_str()).cmp(&(b.0, b.1, b.3.as_str())));
    edges.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1 && a.2 == b.2);
    for (from, to, edge_type, text) in edges {
        let props = PropertyMap::new()
            .with("resolver", CLASS_SUPERTYPE_RESOLVER)
            .with("resolved_by", CLASS_SUPERTYPE_RESOLVER)
            .with("resolution_status", "resolved_static")
            .with("binding", text);
        let _ = graph.add_edge(from, to, edge_type, props);
    }
}

/// The annotation's name as written: `@a.b.C(x = 1)` -> `a.b.C`.
fn annotation_name(text: &str) -> String {
    let text = text.trim().trim_start_matches('@');
    text[..text.find('(').unwrap_or(text.len())].chars().filter(|c| !c.is_whitespace()).collect()
}

/// every annotation use (`annotation_uses`, written by the mapper on the owning type or
/// method) is resolved like a supertype from its owner: `References` owner→annotation type of the repository
/// (`@interface`), and `annotation_types` = the qualified names the uses provably denote (repository, a
/// single-type import, a qualified use, `java.lang`). Recomputed on every pass.
fn annotations(graph: &mut CodeGraph, t: &Tables) {
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(ANNOTATION_RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let owners: Vec<(NodeId, String, Option<String>, String)> = graph
        .iter_nodes()
        .filter_map(|(id, n)| {
            let raw = n.properties.get_string("annotation_uses")?;
            // the property is shared by every language; this pass resolves Java's
            let path = n.properties.get_string("path").filter(|p| p.ends_with(".java"))?;
            Some((id, path.to_owned(), n.properties.get_string("parent_class").map(str::to_owned), raw.to_owned()))
        })
        .collect();
    let mut edges: Vec<(NodeId, NodeId, String, Vec<String>)> = Vec::new();
    let mut types: Vec<(NodeId, Vec<String>)> = Vec::new();
    for (owner, path, parent, raw) in owners {
        let uses: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
        // the scope the names are written in: the owner type, the method's class, or a member of the file
        let context = t.types.get(&owner).map(|ty| Type {
            path: ty.path.clone(), simple: ty.simple.clone(), supers: Vec::new(), nested: ty.nested, methods: HashSet::new(),
        }).or_else(|| {
            let class = parent.as_ref().and_then(|p| t.by_fqn.get(p)).filter(|ids| ids.len() == 1).map(|ids| ids[0])?;
            t.types.get(&class).map(|ty| Type { path: ty.path.clone(), simple: ty.simple.clone(), supers: Vec::new(), nested: true, methods: HashSet::new() })
        }).unwrap_or(Type { path: path.clone(), simple: String::new(), supers: Vec::new(), nested: true, methods: HashSet::new() });
        let mut by_target: HashMap<NodeId, (String, Vec<String>)> = HashMap::new();
        let mut names: BTreeSet<String> = BTreeSet::new();
        for u in &uses {
            let (Some(text), Some(element)) = (u["annotation"].as_str(), u["element"].as_str()) else { continue };
            let name = annotation_name(text);
            if name.is_empty() {
                continue;
            }
            match t.classify(&context, &name) {
                Super::Repo(target) => {
                    let is_annotation = graph.get_node(target).is_ok_and(|n| {
                        n.node_type == NodeType::Interface
                            && n.properties.get_string_list_compat("attributes").unwrap_or_default().iter().any(|a| a == "annotation")
                    });
                    if is_annotation {
                        let fqn = graph.get_node(target).ok().and_then(|n| n.properties.get_string("name").map(str::to_owned)).unwrap_or_default();
                        names.insert(fqn);
                        let entry = by_target.entry(target).or_insert_with(|| (name.clone(), Vec::new()));
                        if !entry.1.iter().any(|e| e == element) {
                            entry.1.push(element.to_owned());
                        }
                    }
                }
                _ => {
                    // an external annotation: the name a qualified use, a single-type import or `java.lang` proves
                    let file = t.files.get(&context.path);
                    let suffix = format!(".{name}");
                    let single: Vec<&String> = file.map(|f| f.single.iter().filter(|i| i.ends_with(&suffix)).collect()).unwrap_or_default();
                    if name.contains('.') {
                        names.insert(name.clone());
                    } else if let [one] = single.as_slice() {
                        names.insert((*one).clone());
                    } else if single.is_empty() && JAVA_LANG_ANNOTATIONS.contains(&name.as_str()) {
                        names.insert(format!("java.lang.{name}"));
                    }
                }
            }
        }
        for (target, (name, elements)) in by_target {
            if target != owner {
                edges.push((owner, target, name, elements));
            }
        }
        types.push((owner, names.into_iter().collect()));
    }
    for (owner, names) in types {
        let Ok(node) = graph.get_node(owner) else { continue };
        let mut props = node.properties.clone();
        if names.is_empty() {
            props.remove("annotation_types");
        } else {
            props = props.with("annotation_types", names);
        }
        let _ = graph.update_node_properties(owner, props);
    }
    edges.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    for (from, to, name, elements) in edges {
        let props = PropertyMap::new()
            .with("resolver", ANNOTATION_RESOLVER)
            .with("resolved_by", ANNOTATION_RESOLVER)
            .with("resolution_status", "resolved_static")
            .with("binding", name)
            .with("annotated_elements", elements);
        let _ = graph.add_edge(from, to, EdgeType::References, props);
    }
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    // the previous pass's supertype edges go
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| {
            matches!(e.edge_type, EdgeType::Extends | EdgeType::Implements)
                && matches!(e.properties.get_string("resolver"), Some(EXTENDS_RESOLVER | CLASS_SUPERTYPE_RESOLVER))
        })
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    // the previous receiver-type pass is undone first (its sites come back)
    revert_receiver_types(graph);
    revert_external_jdk(graph);
    if graph.iter_nodes().any(|(_, n)| matches!(n.node_type, NodeType::Interface | NodeType::Class) && n.properties.get_int("java_type_start").is_some()) {
        let t = tables(graph);
        interface_extends(graph, &t);
        class_supertypes(graph, &t);
        annotations(graph, &t);
    }
    closed_hierarchy(graph);
    receiver_types(graph);
}

/// same-class sites blocked by the supertypes.
fn closed_hierarchy(graph: &mut CodeGraph) {
    // Revert the previous pass: its edges go back to open sites.
    let previous: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.get_string("resolver") == Some(RESOLVER))
        .map(|(id, e)| (id, e.source_id, e.properties.get_string("java_site").and_then(|s| serde_json::from_str::<Value>(s).ok())))
        .collect();
    let mut reopened: HashMap<NodeId, Vec<Value>> = HashMap::new();
    for (edge, caller, site) in previous {
        let _ = graph.delete_edge(edge);
        if let Some(site) = site {
            reopened.entry(caller).or_default().push(site);
        }
    }
    for (caller, sites) in reopened {
        let mut current = sites_of(graph, caller);
        for site in sites {
            if !current.iter().any(|s| s["callSiteId"] == site["callSiteId"]) {
                current.push(site);
            }
        }
        store(graph, caller, &current);
    }

    let candidates: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| {
            n.node_type == NodeType::Function
                && n.properties.get_string("language") == Some("java")
                && n.properties
                    .get_string("unresolved_call_sites")
                    .is_some_and(|s| s.contains("inheritedCandidate") || s.contains("jdkCandidate"))
        })
        .map(|(id, _)| id)
        .collect();
    if candidates.is_empty() {
        return;
    }
    let t = tables(graph);
    // (path, declaration start) -> function / type
    let mut functions: HashMap<(String, i64), NodeId> = HashMap::new();
    for (id, n) in graph.iter_nodes() {
        if n.node_type == NodeType::Function && n.properties.get_string("language") == Some("java") {
            if let (Some(path), Some(start)) = (n.properties.get_string("path"), n.properties.get_int("declaration_start_byte")) {
                functions.insert((path.to_owned(), start), id);
            }
        }
    }
    let mut types: HashMap<(String, i64), NodeId> = HashMap::new();
    for (id, ty) in &t.types {
        if let Ok(n) = graph.get_node(*id) {
            if let Some(start) = n.properties.get_int("java_type_start") {
                types.insert((ty.path.clone(), start), *id);
            }
        }
    }
    for caller in candidates {
        let path = graph.get_node(caller).ok().and_then(|n| n.properties.get_string("path").map(str::to_owned)).unwrap_or_default();
        let sites = sites_of(graph, caller);
        let mut remaining = Vec::new();
        let mut resolved = Vec::new();
        let mut declared = false;
        for mut site in sites {
            let jdk = (|| {
                let candidate = site.get("jdkCandidate")?;
                let name = candidate["name"].as_str()?;
                let default = jdk_type(candidate["kind"].as_str()?, name)?;
                let mut providers = BTreeSet::new();
                match candidate.get("ownerParent") {
                    // an anonymous or enum-constant body: the hierarchy of its parent
                    Some(parent) => {
                        let supers = t.parent_supers(&path, parent, &types)?;
                        t.jdk_providers_of(None, supers, name, &mut HashSet::new(), &mut providers)?;
                    }
                    None => {
                        let class = *types.get(&(path.clone(), candidate["ownerStart"].as_i64()?))?;
                        t.jdk_providers(class, name, &mut HashSet::new(), &mut providers)?;
                    }
                }
                match providers.len() {
                    0 => Some(default),
                    1 => providers.into_iter().next(),
                    _ => None,
                }
            })();
            if let Some(jdk) = jdk {
                site["originalReason"] = site["reason"].clone();
                site["reason"] = EXTERNAL_JDK.into();
                site["jdkType"] = jdk.into();
                declared = true;
                remaining.push(site);
                continue;
            }
            let target = (|| {
                if site["reason"].as_str() != Some("inherited_binding_unproven") {
                    return None;
                }
                let name = site["name"].as_str()?;
                if UNIVERSAL.contains(&name) {
                    return None;
                }
                let method = *functions.get(&(path.clone(), site["inheritedCandidate"].as_i64()?))?;
                let closed = match site.get("ownerParent") {
                    // an anonymous or enum-constant body: the hierarchy of its parent
                    Some(parent) => t.closed_supers(None, t.parent_supers(&path, parent, &types)?, name, &mut HashSet::new()),
                    None => {
                        let class = *types.get(&(path.clone(), site["ownerStart"].as_i64()?))?;
                        t.closed(class, name, &mut HashSet::new())
                    }
                };
                closed.then_some(method)
            })();
            match target {
                Some(method) => resolved.push((method, site)),
                None => remaining.push(site),
            }
        }
        if resolved.is_empty() && !declared {
            continue;
        }
        for (method, site) in resolved {
            let mut props = PropertyMap::new()
                .with("resolver", RESOLVER)
                .with("resolved_by", RESOLVER)
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("binding", site["callee"].as_str().unwrap_or("").to_owned())
                .with("is_direct", true)
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned())
                .with("java_site", site.to_string());
            for (source, destination) in
                [("line", "call_site_line"), ("column", "call_site_column"), ("endLine", "call_site_end_line"), ("endColumn", "call_site_end_column")]
            {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            // a call of a chain over several lines is at the line of its name
            if let (Some(name), Some(line)) = (site["nameLine"].as_i64(), site["line"].as_i64()) {
                props = props.with("call_site_line", name).with("call_site_start_line", line);
            }
            let _ = graph.add_edge(caller, method, EdgeType::Calls, props);
        }
        store(graph, caller, &remaining);
    }
}

/// `x.m(…)` with `x` a variable of
/// declared class type `T` (local, enhanced `for`, parameter, field; `receiverType` of the site, written by the
/// extractor) resolves to the method `m` of `T` or of its repository supertypes.
#[path = "java_overload.rs"]
mod overload;

const RECEIVER_RESOLVER: &str = "java_receiver_type_v1";
/// The sites the receiver pass resolved, kept on the caller: they come back on every pass, also when the file of
/// the target was parsed again (its edges went with its nodes).
const RECEIVER_SITES: &str = "java_receiver_resolved_sites";

fn revert_receiver_types(graph: &mut CodeGraph) {
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.get_string("resolver") == Some(RECEIVER_RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let callers: Vec<(NodeId, String)> = graph
        .iter_nodes()
        .filter_map(|(id, n)| n.properties.get_string(RECEIVER_SITES).map(|raw| (id, raw.to_owned())))
        .collect();
    for (id, raw) in callers {
        let mut current = sites_of(graph, id);
        for site in serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default() {
            if !current.iter().any(|s| s["callSiteId"] == site["callSiteId"]) {
                current.push(site);
            }
        }
        store(graph, id, &current);
        if let Ok(node) = graph.get_node(id) {
            let mut props = node.properties.clone();
            props.remove(RECEIVER_SITES);
            let _ = graph.update_node_properties(id, props);
        }
    }
}

/// (path, `java_type_start`) of every repository type.
fn type_starts(graph: &CodeGraph, t: &Tables) -> HashMap<(String, i64), NodeId> {
    let mut types = HashMap::new();
    for (id, ty) in &t.types {
        if let Some(start) = graph.get_node(*id).ok().and_then(|n| n.properties.get_int("java_type_start")) {
            types.insert((ty.path.clone(), start), *id);
        }
    }
    types
}

/// A method declared by a repository type: node, parameter types as written, varargs.
struct Method {
    id: NodeId,
    name: String,
    parameters: Vec<String>,
    varargs: bool,
}

fn methods_of(graph: &CodeGraph, class: NodeId) -> Option<Vec<Method>> {
    let mut out = Vec::new();
    for member in graph.get_neighbors(class, codegraph::Direction::Outgoing).ok()? {
        let Ok(node) = graph.get_node(member) else { continue };
        if node.node_type != NodeType::Function || node.properties.get_bool("java_constructor") == Some(true) {
            continue;
        }
        // without the parameter types (a graph of an older extractor) no overload can be proven
        let parameters = node.properties.get_string_list("java_parameter_types")?.to_vec();
        out.push(Method {
            id: member,
            name: node.properties.get_string("name").unwrap_or("").to_owned(),
            parameters,
            varargs: node.properties.get_bool("java_varargs") == Some(true),
        });
    }
    Some(out)
}

impl Tables {
    /// No supertype of `class`, transitively, can declare a member type `simple` (repository supertypes without a
    /// nested type of that name in their file, closed-list JDK types).
    fn no_member_type(&self, class: NodeId, simple: &str, seen: &mut HashSet<NodeId>) -> bool {
        self.supers(class).into_iter().all(|found| match found {
            Super::Jdk(..) => true,
            Super::Unknown => false,
            Super::Repo(id) => {
                if !seen.insert(id) {
                    return true;
                }
                let path = &self.types[&id].path;
                !self.types.values().any(|t| t.nested && t.simple == simple && &t.path == path)
                    && self.no_member_type(id, simple, seen)
            }
        })
    }

    /// `class` and its repository supertypes, transitively; None when a supertype is unknown or a closed-list JDK
    /// supertype declares `name`.
    fn hierarchy(&self, class: NodeId, name: &str) -> Option<Vec<NodeId>> {
        let mut out = vec![class];
        let mut seen: HashSet<NodeId> = HashSet::from([class]);
        let mut index = 0;
        while index < out.len() {
            for found in self.supers(out[index]) {
                match found {
                    Super::Repo(id) => {
                        if seen.insert(id) {
                            out.push(id);
                        }
                    }
                    Super::Jdk(_, methods) if !methods.contains(&name) => {}
                    _ => return None,
                }
            }
            index += 1;
        }
        Some(out)
    }
}

/// The first simple name of a written type (`a.B<C>` -> `a`).
fn first_name(text: &str) -> &str {
    let end = text.find(|c: char| c == '<' || c == '.' || c.is_whitespace()).unwrap_or(text.len());
    &text[..end]
}

/// the method a site with `receiverType` provably calls. The type is the file's
/// (`typeStart`) or the unique repository type the written name denotes from the file (as a supertype is
/// classified), never one an inherited member type may hide. The method is the declaration of `name` with the
/// call's arity (varargs included) in the type and its supertypes, all known: one parameter signature, declared by
/// a type every other declaring type is a supertype of (the most derived override). Any doubt: None.
fn receiver_target(
    ctx: &mut overload::Ctx,
    graph: &CodeGraph,
    t: &Tables,
    types: &HashMap<(String, i64), NodeId>,
    members: &mut HashMap<NodeId, Option<Vec<Method>>>,
    path: &str,
    receiver: &Value,
) -> Option<NodeId> {
    let name = receiver["name"].as_str()?;
    let arity = receiver["arity"].as_u64()? as usize;
    if OBJECT.contains(&name) {
        return None;
    }
    // a receiver whose type is an expression evaluated with the generic model
    let class = if let Some(expr) = receiver.get("expr") {
        match generics::eval(graph, t, types, path, expr, 0) {
            generics::Tv::Repo(id, _) => id,
            _ => return None,
        }
    } else {
        declared_class(t, types, path, receiver)?
    };
    // the argument types, in the caller's file
    let args: Option<Vec<overload::St>> = receiver["args"]
        .as_array()
        .filter(|a| a.len() == arity)
        .map(|a| a.iter().map(|x| ctx.argument(path, x)).collect());
    // `T.m(…)`: no field `T` inherited by an enclosing type, a static method
    if receiver["static"] == true {
        let first = receiver["text"].as_str()?.split('.').next()?;
        for scope in receiver["scopes"].as_array()? {
            if !no_field(graph, t, types, path, scope, first) {
                return None;
            }
        }
        let method = method_in(ctx, graph, t, members, class, name, arity, args.as_deref())?;
        return graph.get_node(method).ok()?.properties.get_bool("is_static").unwrap_or(false).then_some(method);
    }
    method_in(ctx, graph, t, members, class, name, arity, args.as_deref())
}

/// no field named `name` is declared by the enclosing type `scope` (a start, or an anonymous
/// body's written supertypes) or inherited from its supertypes (repository types by `java_fields`, closed-list JDK
/// types have none); an unknown supertype may declare it.
fn no_field(graph: &CodeGraph, t: &Tables, types: &HashMap<(String, i64), NodeId>, path: &str, scope: &Value, name: &str) -> bool {
    let mut queue: Vec<NodeId> = Vec::new();
    match scope.as_i64() {
        Some(start) => match types.get(&(path.to_owned(), start)) {
            Some(id) => queue.push(*id),
            None => return false,
        },
        None => {
            let body = Type { path: path.to_owned(), simple: String::new(), supers: Vec::new(), nested: true, methods: HashSet::new() };
            let Some(supers) = scope["supers"].as_array() else { return false };
            for written in supers {
                match written.as_str().map(|w| t.classify(&body, w)) {
                    Some(Super::Repo(id)) => queue.push(id),
                    Some(Super::Jdk(..)) => {}
                    _ => return false,
                }
            }
        }
    }
    let mut seen: HashSet<NodeId> = queue.iter().copied().collect();
    while let Some(id) = queue.pop() {
        let declares = graph
            .get_node(id)
            .ok()
            .and_then(|n| n.properties.get_string_list_compat("java_fields"))
            .is_some_and(|fields| fields.iter().any(|f| f == name));
        if declares {
            return false;
        }
        for s in t.supers(id) {
            match s {
                Super::Repo(next) => {
                    if seen.insert(next) {
                        queue.push(next);
                    }
                }
                Super::Jdk(..) => {}
                Super::Unknown => return false,
            }
        }
    }
    true
}

/// the constructor a creation `new T(…)`,
/// `this(…)` or `super(…)` calls (a creation with an anonymous body: the type `T`, class or interface): `T` resolved as a declared receiver type (or the
/// caller's class, or its only repository superclass), then its only constructor accepting the arity (varargs
/// included); a class declaring no constructor has the implicit one, the class node itself, for zero arguments.
/// Anything else (overloads of that arity, an external or unknown type, an interface, an enum): None.
fn constructor_target(
    ctx: &mut overload::Ctx,
    graph: &CodeGraph,
    t: &Tables,
    types: &HashMap<(String, i64), NodeId>,
    path: &str,
    site: &Value,
) -> Option<NodeId> {
    let arity = site["arity"].as_u64()? as usize;
    let is_class = |id: NodeId| {
        graph.get_node(id).is_ok_and(|n| {
            let attributes = n.properties.get_string_list_compat("attributes").unwrap_or_default();
            n.node_type == NodeType::Class && !attributes.iter().any(|a| matches!(a.as_str(), "enum" | "interface" | "annotation"))
        })
    };
    let class = match site["delegation"].as_str() {
        Some(kind) => {
            let own = *types.get(&(path.to_owned(), site["ownerStart"].as_i64()?))?;
            match kind {
                "this" => own,
                "super" => {
                    let classes: Vec<NodeId> = t
                        .supers(own)
                        .into_iter()
                        .filter_map(|s| match s {
                            Super::Repo(id) if is_class(id) => Some(id),
                            _ => None,
                        })
                        .collect();
                    let [one] = classes[..] else { return None };
                    one
                }
                _ => return None,
            }
        }
        None => declared_class(t, types, path, site)?,
    };
    // a creation with an anonymous body names the instantiated type itself (class or
    // interface), as the compiler's reference does (the anonymous class's constructor is not a declaration)
    if site["anonymous"].as_bool() == Some(true) {
        let ok = graph.get_node(class).is_ok_and(|n| {
            let attributes = n.properties.get_string_list_compat("attributes").unwrap_or_default();
            matches!(n.node_type, NodeType::Class | NodeType::Interface) && !attributes.iter().any(|a| matches!(a.as_str(), "enum" | "annotation"))
        });
        return ok.then_some(class);
    }
    if !is_class(class) {
        return None;
    }
    let constructors: Vec<(NodeId, usize, bool)> = graph
        .get_neighbors(class, codegraph::Direction::Outgoing)
        .ok()?
        .into_iter()
        .filter_map(|member| {
            let node = graph.get_node(member).ok()?;
            // initializer blocks and field initializers are synthetic, never a constructor declaration
            (node.node_type == NodeType::Function
                && node.properties.get_bool("java_constructor") == Some(true)
                && node.properties.get_bool("is_synthetic") != Some(true))
            .then(|| {
                let count = node.properties.get_string_list("java_parameter_types").map(|p| p.len()).unwrap_or(usize::MAX);
                (member, count, node.properties.get_bool("java_varargs") == Some(true))
            })
        })
        .collect();
    if constructors.iter().any(|(_, count, _)| *count == usize::MAX) {
        return None;
    }
    if constructors.is_empty() {
        return (arity == 0 && site["delegation"].is_null()).then_some(class);
    }
    let fits: Vec<NodeId> = constructors
        .iter()
        .filter(|(_, count, varargs)| *count == arity || (*varargs && arity + 1 >= *count))
        .map(|(id, _, _)| *id)
        .collect();
    if let [one] = fits[..] {
        return Some(one);
    }
    // overloads of the arity, selected by the argument types
    let args: Vec<overload::St> = site["args"].as_array().filter(|a| a.len() == arity)?.iter().map(|x| ctx.argument(path, x)).collect();
    let candidates: Vec<overload::Candidate> = fits.iter().map(|id| ctx.candidate(*id)).collect::<Option<_>>()?;
    ctx.select(&candidates, &args)
}

/// the repository type a declared receiver type (`typeStart`, or `text` with the types
/// enclosing the declaration) denotes; None when an inherited member type may hide the name or nothing unique fits.
fn declared_class(t: &Tables, types: &HashMap<(String, i64), NodeId>, path: &str, receiver: &Value) -> Option<NodeId> {
    let class = match receiver["typeStart"].as_i64() {
        Some(start) => *types.get(&(path.to_owned(), start))?,
        None => {
            let text = receiver["text"].as_str()?;
            let simple = first_name(text);
            for enclosing in receiver["enclosing"].as_array()? {
                match enclosing.as_i64() {
                    Some(start) => {
                        let enclosing = *types.get(&(path.to_owned(), start))?;
                        if !t.no_member_type(enclosing, simple, &mut HashSet::new()) {
                            return None;
                        }
                    }
                    // an anonymous body: its written supertype, as from a nested type of the file
                    None => {
                        let body = Type { path: path.to_owned(), simple: String::new(), supers: Vec::new(), nested: true, methods: HashSet::new() };
                        for written in enclosing["supers"].as_array()? {
                            match t.classify(&body, written.as_str()?) {
                                Super::Jdk(..) => {}
                                Super::Repo(id) => {
                                    let own = &t.types[&id].path;
                                    if t.types.values().any(|x| x.nested && x.simple == simple && &x.path == own)
                                        || !t.no_member_type(id, simple, &mut HashSet::new())
                                    {
                                        return None;
                                    }
                                }
                                Super::Unknown => return None,
                            }
                        }
                    }
                }
            }
            let context = Type { path: path.to_owned(), simple: String::new(), supers: Vec::new(), nested: false, methods: HashSet::new() };
            match t.classify(&context, text) {
                // a member type is never in scope by its simple name in another type, unless imported by name
                Super::Repo(id) if !t.types[&id].nested => id,
                Super::Unknown => member_import(t, path, first_name(text)).filter(|_| !text.contains('.'))?,
                _ => return None,
            }
        }
    };
    Some(class)
}

/// the member type `simple` a file imports by name (`import a.b.Outer.Inner;`): the
/// top-level type `a.b.Outer` of the repository and the only member type `Inner` declared in its file (legal code
/// then declares it in `Outer`).
fn member_import(t: &Tables, path: &str, simple: &str) -> Option<NodeId> {
    let file = t.files.get(path)?;
    let suffix = format!(".{simple}");
    let [import] = file.single.iter().filter(|i| i.ends_with(&suffix)).collect::<Vec<_>>()[..] else { return None };
    let outer = import.strip_suffix(&suffix)?;
    let [outer] = t.by_fqn.get(outer)?.as_slice() else { return None };
    let outer = t.types.get(outer).filter(|o| !o.nested)?;
    let found: Vec<NodeId> = t.types.iter().filter(|(_, x)| x.nested && x.simple == simple && x.path == outer.path).map(|(id, _)| *id).collect();
    let [one] = found[..] else { return None };
    Some(one)
}

/// the method `name` with the call's arity in `class` and its known supertypes (the
/// most derived override), or the own method of an open hierarchy.
#[allow(clippy::too_many_arguments)]
fn method_in(
    ctx: &mut overload::Ctx,
    graph: &CodeGraph,
    t: &Tables,
    members: &mut HashMap<NodeId, Option<Vec<Method>>>,
    class: NodeId,
    name: &str,
    arity: usize,
    args: Option<&[overload::St]>,
) -> Option<NodeId> {
    let Some(hierarchy) = t.hierarchy(class, name) else {
        return own_method(graph, t, members, class, name, arity);
    };
    for id in &hierarchy {
        let attributes = graph.get_node(*id).ok()?.properties.get_string_list_compat("attributes").unwrap_or_default();
        if (attributes.iter().any(|a| a == "enum") && ENUM.contains(&name))
            || (attributes.iter().any(|a| a == "record") && RECORD.contains(&name))
        {
            return None;
        }
    }
    let mut candidates: Vec<(NodeId, NodeId, String)> = Vec::new();
    for id in &hierarchy {
        let methods = members.entry(*id).or_insert_with(|| methods_of(graph, *id)).as_ref()?;
        for m in methods.iter().filter(|m| m.name == name) {
            let fits = m.parameters.len() == arity || (m.varargs && arity + 1 >= m.parameters.len());
            if fits {
                let signature: Vec<String> = m.parameters.iter().map(|p| p.chars().filter(|c| !c.is_whitespace()).collect()).collect();
                candidates.push((*id, m.id, format!("{}{}", signature.join(","), if m.varargs { "..." } else { "" })));
            }
        }
    }
    let signatures: Vec<&str> = {
        let mut seen: Vec<&str> = Vec::new();
        for (_, _, s) in &candidates {
            if !seen.contains(&s.as_str()) {
                seen.push(s);
            }
        }
        seen
    };
    // the most derived declaration of each signature: every other declaring type is one of its supertypes
    let most_derived = |signature: &str| -> Option<NodeId> {
        let of: Vec<&(NodeId, NodeId, String)> = candidates.iter().filter(|(_, _, s)| s == signature).collect();
        let declaring: HashSet<NodeId> = of.iter().map(|(owner, _, _)| *owner).collect();
        let selected: Vec<NodeId> = declaring
            .iter()
            .copied()
            .filter(|owner| {
                let above: HashSet<NodeId> = t.hierarchy(*owner, name).unwrap_or_default().into_iter().collect();
                declaring.iter().all(|other| above.contains(other))
            })
            .collect();
        let [owner] = selected.as_slice() else { return None };
        let mut methods = of.iter().filter(|(o, _, _)| o == owner);
        let (_, method, _) = methods.next()?;
        methods.next().is_none().then_some(*method)
    };
    match signatures.as_slice() {
        [] => None,
        [one] => most_derived(one),
        // several signatures of the arity, selected by the argument types
        many => {
            let args = args?;
            let mut selected: Vec<overload::Candidate> = Vec::new();
            for signature in many {
                let candidate = ctx.candidate(most_derived(signature)?)?;
                // the same parameter types written differently (`String`, `java.lang.String`) are one signature
                let known = candidate.parameters.iter().all(|p| matches!(p, overload::St::Prim(_) | overload::St::Repo(_) | overload::St::Jdk(_)));
                if known && selected.iter().any(|c| c.parameters == candidate.parameters && c.varargs == candidate.varargs) {
                    return None;
                }
                selected.push(candidate);
            }
            ctx.select(&selected, args)
        }
    }
}

/// when the hierarchy of `class` is not closed (an unknown supertype, or a
/// closed-list JDK supertype declaring `name`), the method `class` itself declares is still the static target if it
/// is the only `name` of `class` (any arity) and accepts the call's arity (varargs: at least the fixed parameters).
/// Kept open: several `name` in `class`, a `name` only inherited, a `name` its known repository supertypes also
/// declare with another signature (an inherited overload may be selected), `Enum`/`Record` names of such types.
fn own_method(
    graph: &CodeGraph,
    t: &Tables,
    members: &mut HashMap<NodeId, Option<Vec<Method>>>,
    class: NodeId,
    name: &str,
    arity: usize,
) -> Option<NodeId> {
    let signature = |m: &Method| {
        let written: Vec<String> = m.parameters.iter().map(|p| p.chars().filter(|c| !c.is_whitespace()).collect()).collect();
        format!("{}{}", written.join(","), if m.varargs { "..." } else { "" })
    };
    let (method, own) = {
        let methods = members.entry(class).or_insert_with(|| methods_of(graph, class)).as_ref()?;
        let [m] = methods.iter().filter(|m| m.name == name).collect::<Vec<_>>()[..] else { return None };
        let fits = m.parameters.len() == arity || (m.varargs && arity + 1 >= m.parameters.len());
        if !fits {
            return None;
        }
        (m.id, signature(m))
    };
    // the repository supertypes reachable from `class` (unknown and JDK ones skipped): no other signature of `name`
    let mut seen: HashSet<NodeId> = HashSet::from([class]);
    let mut queue = vec![class];
    while let Some(current) = queue.pop() {
        let attributes = graph.get_node(current).ok()?.properties.get_string_list_compat("attributes").unwrap_or_default();
        if (attributes.iter().any(|a| a == "enum") && ENUM.contains(&name))
            || (attributes.iter().any(|a| a == "record") && RECORD.contains(&name))
        {
            return None;
        }
        for found in t.supers(current) {
            if let Super::Repo(id) = found {
                if seen.insert(id) {
                    if t.types[&id].methods.contains(name) {
                        let methods = members.entry(id).or_insert_with(|| methods_of(graph, id)).as_ref()?;
                        if methods.iter().any(|m| m.name == name && signature(m) != own) {
                            return None;
                        }
                    }
                    queue.push(id);
                }
            }
        }
    }
    Some(method)
}

fn receiver_types(graph: &mut CodeGraph) {
    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| {
            n.node_type == NodeType::Function
                && n.properties.get_string("language") == Some("java")
                && n.properties.get_string("unresolved_call_sites").is_some_and(|s| s.contains("receiverType") || s.contains("constructorType"))
        })
        .map(|(id, _)| id)
        .collect();
    if callers.is_empty() {
        return;
    }
    let t = tables(graph);
    let types = type_starts(graph, &t);
    let mut members: HashMap<NodeId, Option<Vec<Method>>> = HashMap::new();
    let mut outcomes = Vec::new();
    {
        let mut ctx = overload::Ctx::new(graph, &t, &types);
        for caller in callers {
            let path = graph.get_node(caller).ok().and_then(|n| n.properties.get_string("path").map(str::to_owned)).unwrap_or_default();
            let mut remaining = Vec::new();
            let mut resolved = Vec::new();
            for site in sites_of(graph, caller) {
                let target = match (site.get("receiverType"), site.get("constructorType")) {
                    (Some(r), _) => receiver_target(&mut ctx, graph, &t, &types, &mut members, &path, r),
                    (None, Some(c)) => constructor_target(&mut ctx, graph, &t, &types, &path, c),
                    _ => None,
                };
                match target {
                    Some(method) => resolved.push((method, site)),
                    None => remaining.push(site),
                }
            }
            if !resolved.is_empty() {
                outcomes.push((caller, remaining, resolved));
            }
        }
    }
    for (caller, remaining, resolved) in outcomes {
        for (method, site) in &resolved {
            let mut props = PropertyMap::new()
                .with("resolver", RECEIVER_RESOLVER)
                .with("resolved_by", RECEIVER_RESOLVER)
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("binding", site["callee"].as_str().unwrap_or("").to_owned())
                .with("is_direct", true)
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned())
                .with("java_site", site.to_string());
            for (source, destination) in
                [("line", "call_site_line"), ("column", "call_site_column"), ("endLine", "call_site_end_line"), ("endColumn", "call_site_end_column")]
            {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            // a call of a chain over several lines is at the line of its name
            if let (Some(name), Some(line)) = (site["nameLine"].as_i64(), site["line"].as_i64()) {
                props = props.with("call_site_line", name).with("call_site_start_line", line);
            }
            let _ = graph.add_edge(caller, *method, EdgeType::Calls, props);
        }
        store(graph, caller, &remaining);
        let sites: Vec<&Value> = resolved.iter().map(|(_, site)| site).collect();
        if let Ok(node) = graph.get_node(caller) {
            let props = node.properties.clone().with(RECEIVER_SITES, serde_json::to_string(&sites).unwrap_or_else(|_| "[]".to_owned()));
            let _ = graph.update_node_properties(caller, props);
        }
    }
}

/// the element types of JDK and
/// Spring Data generics through a closed, versioned model of library signatures (no name heuristics), and the
/// evaluation of a receiver's type expression (`declared`, `call`, `lambda`) with type-parameter substitution through
/// repository supertypes.
mod generics {
    use super::{declared_class, methods_of, Super, Tables, Type};
    use codegraph::{CodeGraph, NodeId};
    use serde_json::Value;
    use std::collections::{HashMap, HashSet};

    /// A type value: a repository type or a model type with its arguments, or unknown.
    #[derive(Clone, Debug, PartialEq)]
    pub(super) enum Tv {
        Repo(NodeId, Vec<Tv>),
        Model(&'static str, Vec<Tv>),
        Unknown,
    }

    struct ModelType {
        fqn: &'static str,
        params: &'static [&'static str],
        supers: &'static [&'static str],
        returns: &'static [(&'static str, &'static str)],
        /// (method, argument, lambda parameter types)
        lambdas: &'static [(&'static str, usize, &'static [&'static str])],
    }

    const STREAM_T: &str = "java.util.stream.Stream<T>";
    const OPTIONAL_T: &str = "java.util.Optional<T>";

    /// Model version 1.
    const MODEL: &[ModelType] = &[
        ModelType {
            fqn: "java.util.Optional",
            params: &["T"],
            supers: &[],
            returns: &[("get", "T"), ("orElse", "T"), ("orElseThrow", "T"), ("orElseGet", "T"), ("filter", OPTIONAL_T)],
            lambdas: &[("ifPresent", 0, &["T"]), ("ifPresentOrElse", 0, &["T"]), ("map", 0, &["T"]), ("filter", 0, &["T"]), ("flatMap", 0, &["T"])],
        },
        ModelType { fqn: "java.lang.Iterable", params: &["T"], supers: &[], returns: &[], lambdas: &[("forEach", 0, &["T"])] },
        ModelType {
            fqn: "java.util.Collection",
            params: &["E"],
            supers: &["java.lang.Iterable<E>"],
            returns: &[("stream", "java.util.stream.Stream<E>")],
            lambdas: &[],
        },
        ModelType { fqn: "java.util.List", params: &["E"], supers: &["java.util.Collection<E>"], returns: &[("get", "E")], lambdas: &[] },
        ModelType { fqn: "java.util.Set", params: &["E"], supers: &["java.util.Collection<E>"], returns: &[], lambdas: &[] },
        ModelType {
            fqn: "java.util.stream.Stream",
            params: &["T"],
            supers: &[],
            returns: &[
                ("filter", STREAM_T), ("peek", STREAM_T), ("sorted", STREAM_T), ("distinct", STREAM_T), ("limit", STREAM_T),
                ("skip", STREAM_T), ("findFirst", OPTIONAL_T), ("findAny", OPTIONAL_T),
            ],
            lambdas: &[
                ("forEach", 0, &["T"]), ("filter", 0, &["T"]), ("map", 0, &["T"]), ("anyMatch", 0, &["T"]), ("allMatch", 0, &["T"]),
                ("noneMatch", 0, &["T"]), ("peek", 0, &["T"]), ("flatMap", 0, &["T"]),
            ],
        },
        ModelType {
            fqn: "java.util.Map",
            params: &["K", "V"],
            supers: &[],
            returns: &[("get", "V"), ("getOrDefault", "V"), ("values", "java.util.Collection<V>"), ("keySet", "java.util.Set<K>")],
            lambdas: &[("forEach", 0, &["K", "V"])],
        },
        ModelType { fqn: "org.springframework.data.repository.Repository", params: &["T", "ID"], supers: &[], returns: &[], lambdas: &[] },
        ModelType {
            fqn: "org.springframework.data.repository.CrudRepository",
            params: &["T", "ID"],
            supers: &["org.springframework.data.repository.Repository<T,ID>"],
            returns: &[
                ("findById", OPTIONAL_T), ("save", "T"), ("findAll", "java.lang.Iterable<T>"),
                ("findAllById", "java.lang.Iterable<T>"), ("saveAll", "java.lang.Iterable<T>"),
            ],
            lambdas: &[],
        },
        ModelType {
            fqn: "org.springframework.data.repository.ListCrudRepository",
            params: &["T", "ID"],
            supers: &["org.springframework.data.repository.CrudRepository<T,ID>"],
            returns: &[("findAll", "java.util.List<T>"), ("findAllById", "java.util.List<T>"), ("saveAll", "java.util.List<T>")],
            lambdas: &[],
        },
        ModelType {
            fqn: "org.springframework.data.repository.PagingAndSortingRepository",
            params: &["T", "ID"],
            supers: &["org.springframework.data.repository.Repository<T,ID>"],
            returns: &[("findAll", "java.lang.Iterable<T>")],
            lambdas: &[],
        },
        ModelType {
            fqn: "org.springframework.data.repository.ListPagingAndSortingRepository",
            params: &["T", "ID"],
            supers: &["org.springframework.data.repository.PagingAndSortingRepository<T,ID>"],
            returns: &[("findAll", "java.util.List<T>")],
            lambdas: &[],
        },
        ModelType {
            fqn: "org.springframework.data.jpa.repository.JpaRepository",
            params: &["T", "ID"],
            supers: &[
                "org.springframework.data.repository.ListCrudRepository<T,ID>",
                "org.springframework.data.repository.ListPagingAndSortingRepository<T,ID>",
            ],
            returns: &[
                ("findAll", "java.util.List<T>"), ("findAllById", "java.util.List<T>"), ("saveAll", "java.util.List<T>"),
                ("saveAllAndFlush", "java.util.List<T>"), ("getById", "T"), ("getReferenceById", "T"), ("getOne", "T"),
                ("saveAndFlush", "T"),
            ],
            lambdas: &[],
        },
        ModelType {
            fqn: "org.springframework.data.mongodb.repository.MongoRepository",
            params: &["T", "ID"],
            supers: &[
                "org.springframework.data.repository.ListCrudRepository<T,ID>",
                "org.springframework.data.repository.ListPagingAndSortingRepository<T,ID>",
            ],
            returns: &[("findAll", "java.util.List<T>"), ("insert", "T")],
            lambdas: &[],
        },
    ];

    fn model(fqn: &str) -> Option<&'static ModelType> {
        MODEL.iter().find(|m| m.fqn == fqn)
    }

    /// `A<B, C<D>>` -> (`A`, [`B`, `C<D>`]); spaces kept inside the arguments.
    fn split(text: &str) -> (String, Vec<String>) {
        let text = text.trim();
        let Some(open) = text.find('<') else { return (text.to_owned(), Vec::new()) };
        let base = text[..open].trim().to_owned();
        let inner = match text.rfind('>') {
            Some(close) if close > open => &text[open + 1..close],
            _ => return (base, Vec::new()),
        };
        let (mut depth, mut current, mut args) = (0i32, String::new(), Vec::new());
        for c in inner.chars() {
            match c {
                '<' => depth += 1,
                '>' => depth -= 1,
                ',' if depth == 0 => {
                    args.push(std::mem::take(&mut current).trim().to_owned());
                    continue;
                }
                _ => {}
            }
            current.push(c);
        }
        if !current.trim().is_empty() {
            args.push(current.trim().to_owned());
        }
        (base, args)
    }

    /// The model type a written name denotes in the file `path`: never when a repository type has the name; a
    /// qualified name, a single-type import or an on-demand import of its package.
    fn model_fqn(t: &Tables, path: &str, name: &str) -> Option<&'static str> {
        let name: String = name.chars().filter(|c| !c.is_whitespace()).collect();
        if name.contains('.') {
            return model(&name).map(|m| m.fqn);
        }
        let context = Type { path: path.to_owned(), simple: String::new(), supers: Vec::new(), nested: false, methods: HashSet::new() };
        if matches!(t.classify(&context, &name), Super::Repo(_)) {
            return None;
        }
        let file = t.files.get(path);
        let suffix = format!(".{name}");
        let single: Vec<&String> = file.map(|f| f.single.iter().filter(|i| i.ends_with(&suffix)).collect()).unwrap_or_default();
        if let [one] = single.as_slice() {
            return model(one).map(|m| m.fqn);
        }
        if !single.is_empty() {
            return None;
        }
        let mut packages = vec!["java.lang".to_owned()];
        packages.extend(file.map(|f| f.star.clone()).unwrap_or_default());
        let found: Vec<&'static str> = packages.iter().filter_map(|p| model(&format!("{p}.{name}")).map(|m| m.fqn)).collect();
        match found[..] {
            [one] => Some(one),
            _ => None,
        }
    }

    /// The type a text written in the file `path` denotes, `env` binding type parameters.
    fn written(graph: &CodeGraph, t: &Tables, path: &str, text: &str, env: &HashMap<String, Tv>, depth: usize) -> Tv {
        if depth > 12 {
            return Tv::Unknown;
        }
        let text = text.trim();
        if let Some(rest) = text.strip_prefix('?') {
            return match rest.trim().strip_prefix("extends") {
                Some(bound) => written(graph, t, path, bound, env, depth + 1),
                None => Tv::Unknown,
            };
        }
        let (base, args) = split(text);
        if args.is_empty() {
            if let Some(bound) = env.get(&base) {
                return bound.clone();
            }
        }
        let arguments: Vec<Tv> = args.iter().map(|a| written(graph, t, path, a, env, depth + 1)).collect();
        if let Some(fqn) = model_fqn(t, path, &base) {
            return Tv::Model(fqn, arguments);
        }
        let context = Type { path: path.to_owned(), simple: String::new(), supers: Vec::new(), nested: false, methods: HashSet::new() };
        match t.classify(&context, &base) {
            Super::Repo(id) if !t.types[&id].nested => Tv::Repo(id, arguments),
            _ => Tv::Unknown,
        }
    }

    /// A model pattern (`java.util.Optional<T>`, `T`) with the model type's parameters bound.
    fn pattern(text: &str, env: &HashMap<String, Tv>) -> Tv {
        let (base, args) = split(text);
        if args.is_empty() {
            if let Some(bound) = env.get(&base) {
                return bound.clone();
            }
        }
        match model(&base) {
            Some(m) => Tv::Model(m.fqn, args.iter().map(|a| pattern(a, env)).collect()),
            None => Tv::Unknown,
        }
    }

    fn bind(params: &[String], args: &[Tv]) -> Option<HashMap<String, Tv>> {
        // a raw type (no arguments) binds nothing: unknown element types
        if params.len() != args.len() {
            return None;
        }
        Some(params.iter().cloned().zip(args.iter().cloned()).collect())
    }

    /// The type parameters of a repository type (`java_type_parameters`).
    fn type_parameters(graph: &CodeGraph, id: NodeId) -> Vec<String> {
        graph.get_node(id).ok().and_then(|n| n.properties.get_string_list_compat("java_type_parameters")).unwrap_or_default()
    }

    /// The supertypes of `tv` with its arguments substituted.
    fn supers(graph: &CodeGraph, t: &Tables, tv: &Tv, depth: usize) -> Vec<Tv> {
        match tv {
            Tv::Model(fqn, args) => {
                let Some(m) = model(fqn) else { return Vec::new() };
                let params: Vec<String> = m.params.iter().map(|p| p.to_string()).collect();
                let Some(env) = bind(&params, args) else { return Vec::new() };
                m.supers.iter().map(|s| pattern(s, &env)).collect()
            }
            Tv::Repo(id, args) => {
                let Some(ty) = t.types.get(id) else { return Vec::new() };
                let params = type_parameters(graph, *id);
                let env = if params.is_empty() { Some(HashMap::new()) } else { bind(&params, args) };
                let Some(env) = env else { return Vec::new() };
                // the supertypes as written (type arguments included) when the extractor recorded them
                let texts = graph
                    .get_node(*id)
                    .ok()
                    .and_then(|n| n.properties.get_string_list_compat("java_supertypes_written"))
                    .unwrap_or_else(|| ty.supers.clone());
                texts.iter().map(|s| written(graph, t, &ty.path, s, &env, depth + 1)).collect()
            }
            Tv::Unknown => Vec::new(),
        }
    }

    /// The results of `f` on `tv` and its supertypes (most derived first: the first level with results decides; the
    /// results must agree).
    fn lookup(graph: &CodeGraph, t: &Tables, tv: &Tv, depth: usize, f: &dyn Fn(&Tv) -> Option<Tv>) -> Tv {
        if depth > 12 {
            return Tv::Unknown;
        }
        if let Some(found) = f(tv) {
            return found;
        }
        let mut found: Vec<Tv> = Vec::new();
        for s in supers(graph, t, tv, depth) {
            let r = lookup(graph, t, &s, depth + 1, f);
            if r != Tv::Unknown && !found.contains(&r) {
                found.push(r);
            }
        }
        match found.len() {
            1 => found.pop().unwrap(),
            _ => Tv::Unknown,
        }
    }

    fn model_env(fqn: &str, args: &[Tv]) -> Option<(&'static ModelType, HashMap<String, Tv>)> {
        let m = model(fqn)?;
        let params: Vec<String> = m.params.iter().map(|p| p.to_string()).collect();
        Some((m, bind(&params, args)?))
    }

    /// The type `tv.name(…)` returns.
    fn returns(graph: &CodeGraph, t: &Tables, tv: &Tv, name: &str, arity: usize) -> Tv {
        let own = |x: &Tv| -> Option<Tv> {
            match x {
                Tv::Model(fqn, args) => {
                    let (m, env) = model_env(fqn, args)?;
                    m.returns.iter().find(|(n, _)| *n == name).map(|(_, p)| pattern(p, &env))
                }
                Tv::Repo(id, args) => {
                    // a method the repository type declares: its written return type, in its file
                    let methods = methods_of(graph, *id)?;
                    let named: Vec<_> = methods.iter().filter(|m| m.name == name).collect();
                    if named.is_empty() {
                        return None;
                    }
                    let fitting: Vec<_> = named.iter().filter(|m| m.parameters.len() == arity || (m.varargs && arity + 1 >= m.parameters.len())).collect();
                    let [m] = fitting[..] else { return Some(Tv::Unknown) };
                    let ret = graph.get_node(m.id).ok()?.properties.get_string("return_type")?.to_owned();
                    let params = type_parameters(graph, *id);
                    let env = if params.is_empty() { HashMap::new() } else { bind(&params, args)? };
                    Some(written(graph, t, &t.types.get(id)?.path, &ret, &env, 1))
                }
                Tv::Unknown => Some(Tv::Unknown),
            }
        };
        lookup(graph, t, tv, 0, &own)
    }

    /// The type of parameter `parameter` of the lambda passed as argument `argument` of `tv.name(…)`.
    fn lambda(graph: &CodeGraph, t: &Tables, tv: &Tv, name: &str, argument: usize, parameter: usize) -> Tv {
        let own = |x: &Tv| -> Option<Tv> {
            match x {
                Tv::Model(fqn, args) => {
                    let (m, env) = model_env(fqn, args)?;
                    let (_, _, params) = m.lambdas.iter().find(|(n, a, _)| *n == name && *a == argument)?;
                    Some(params.get(parameter).map_or(Tv::Unknown, |p| pattern(p, &env)))
                }
                // a repository method with a functional parameter is not modelled
                Tv::Repo(id, _) => t.types.get(id).filter(|ty| ty.methods.contains(name)).map(|_| Tv::Unknown),
                Tv::Unknown => Some(Tv::Unknown),
            }
        };
        lookup(graph, t, tv, 0, &own)
    }

    /// The value of a receiver type expression of the file `path`.
    pub(super) fn eval(
        graph: &CodeGraph,
        t: &Tables,
        types: &HashMap<(String, i64), NodeId>,
        path: &str,
        expr: &Value,
        depth: usize,
    ) -> Tv {
        if depth > 12 {
            return Tv::Unknown;
        }
        if let Some(declared) = expr.get("declared") {
            let Some(text) = declared["text"].as_str() else { return Tv::Unknown };
            let (base, args) = split(text);
            let env = HashMap::new();
            let arguments: Vec<Tv> = args.iter().map(|a| written(graph, t, path, a, &env, 1)).collect();
            if let Some(id) = declared_class(t, types, path, declared) {
                return Tv::Repo(id, arguments);
            }
            return match model_fqn(t, path, &base) {
                Some(fqn) => Tv::Model(fqn, arguments),
                None => Tv::Unknown,
            };
        }
        if let Some(call) = expr.get("call") {
            let on = eval(graph, t, types, path, &call["on"], depth + 1);
            let (Some(name), Some(arity)) = (call["name"].as_str(), call["arity"].as_u64()) else { return Tv::Unknown };
            return returns(graph, t, &on, name, arity as usize);
        }
        if let Some(l) = expr.get("lambda") {
            let on = eval(graph, t, types, path, &l["on"], depth + 1);
            let (Some(name), Some(argument), Some(parameter)) = (l["name"].as_str(), l["argument"].as_u64(), l["parameter"].as_u64()) else {
                return Tv::Unknown;
            };
            return lambda(graph, t, &on, name, argument as usize, parameter as usize);
        }
        Tv::Unknown
    }
}

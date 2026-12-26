// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! PHP sites resolved to the
//! function, method or constructor the runtime calls, when the repository proves it. A
//! function or class is proven by an unconditional declaration in the same file (another
//! loaded definition would be a fatal redeclaration), or, for a namespaced name, by the only
//! (unconditional) declaration in the repository. Methods are looked up in the class, its
//! traits and its parents; `$this->m()` and `static::m()` only when no subclass can
//! override the method.
//!
//! a method call on any other invocant resolves when the invocant's static type is derivable
//! from declarations (`new C`, typed parameters and properties, declared return types) to the unique method of
//! that class or its repository ancestors; an interface (or abstract method) stays `interface_dispatch`.
//! every `extends`/`implements` clause is an Extends/Implements edge to the declaration of
//! that fully qualified name (same file, else the only one in the repository), recomputed on every pass.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// marker of the inheritance edges this pass owns.
const INHERIT_RESOLVER: &str = "php_inherit_v1";

struct Decl {
    id: NodeId,
    path: String,
    conditional: bool,
}

struct ClassInfo {
    kind: String,
    path: String,
    parent: Option<String>,
    interfaces: Vec<String>,
    traits: Vec<String>,
    trait_rules: bool,
    is_final: bool,
    /// property name -> declared class (FQN)
    properties: HashMap<String, String>,
    private_properties: Vec<String>,
    /// lowercased method name -> (node, visibility, final)
    methods: HashMap<String, (NodeId, String, bool)>,
}

struct Index {
    /// lowercased fully qualified name -> declarations
    functions: HashMap<String, Vec<Decl>>,
    classes: HashMap<String, Vec<Decl>>,
    info: HashMap<NodeId, ClassInfo>,
    /// method -> (declared return class or `static`, its file)
    returns: HashMap<NodeId, (String, String)>,
    abstract_methods: HashSet<NodeId>,
    /// simple names of the functions and methods with a parameter by reference
    by_reference: HashSet<String>,
}

impl Index {
    /// the declaration a supertype name denotes: the unconditional one of the same file,
    /// else the only one in the repository (an ambiguous or absent name has no edge).
    fn inherit_target(&self, name: &str, path: &str) -> Option<NodeId> {
        let decls = self.classes.get(&name.to_ascii_lowercase())?;
        if let Some(d) = decls.iter().find(|d| d.path == path && !d.conditional) {
            return Some(d.id);
        }
        match decls.as_slice() {
            [d] => Some(d.id),
            _ => None,
        }
    }

    /// the declared class of a property of `class`, its traits or its parents, resolved.
    fn property(&self, class: NodeId, name: &str, depth: usize) -> Result<NodeId, &'static str> {
        if depth > 64 {
            return Err("receiver_type_unproven");
        }
        let info = &self.info[&class];
        if let Some(declared) = info.properties.get(name) {
            return self.class(declared, &info.path);
        }
        for t in &info.traits {
            if let Ok(t) = self.class(t, &info.path) {
                if let Ok(found) = self.property(t, name, depth + 1) {
                    return Ok(found);
                }
            }
        }
        match &info.parent {
            Some(parent) => {
                let parent = self.class(parent, &info.path).map_err(|_| "receiver_type_unproven")?;
                if self.info[&parent].private_properties.iter().any(|p| p == name) {
                    return Err("receiver_type_unproven");
                }
                self.property(parent, name, depth + 1)
            }
            None => Err("receiver_type_unproven"),
        }
    }

    /// the static type of a receiver type expression of a site.
    fn type_of(&self, expr: &Value, site: &Value, path: &str, depth: usize) -> Result<NodeId, &'static str> {
        if depth > 32 {
            return Err("receiver_type_unproven");
        }
        let name = expr["name"].as_str().unwrap_or("");
        match expr["t"].as_str().unwrap_or("") {
            "this" => scope_class(self, site, path).map(|(class, _)| class),
            "class" => match name {
                "self" => scope_class(self, site, path).map(|(class, _)| class),
                "parent" => {
                    let (class, info) = scope_class(self, site, path)?;
                    let parent = info.parent.as_deref().ok_or("no_class_scope")?;
                    self.class(parent, &self.info[&class].path).map_err(|_| "inherited_or_external")
                }
                class => self.class(class, path),
            },
            "prop" => {
                let owner = self.type_of(&expr["of"], site, path, depth + 1)?;
                self.property(owner, name, 0)
            }
            "call" | "scall" => {
                let owner = if expr["t"] == "call" {
                    self.type_of(&expr["of"], site, path, depth + 1)?
                } else {
                    let class = expr["class"].as_str().unwrap_or("");
                    static_class_named(self, class, site, path)?
                };
                let (method, _) = self.method(owner, name, &self.info[&owner].path, 0)?;
                match self.returns.get(&method) {
                    Some((declared, _)) if declared == "static" => Ok(owner),
                    Some((declared, file)) => self.class(declared, file),
                    None => Err("receiver_type_unproven"),
                }
            }
            _ => Err("receiver_type_unproven"),
        }
    }

    /// `descendant` is `ancestor` or one of its repository subclasses.
    fn extends(&self, descendant: NodeId, ancestor: NodeId) -> bool {
        let mut current = Some(descendant);
        for _ in 0..64 {
            let Some(class) = current else { return false };
            if class == ancestor {
                return true;
            }
            let info = &self.info[&class];
            current = info.parent.as_deref().and_then(|p| self.class(p, &info.path).ok());
        }
        false
    }

    /// The code of a site sees a method of `owner`. A trait is a part of the class that uses it.
    fn visible(&self, owner: NodeId, name: &str, site: &Value, path: &str) -> bool {
        let info = &self.info[&owner];
        let Some((_, visibility, _)) = info.methods.get(&name.to_ascii_lowercase()) else { return true };
        if visibility == "public" {
            return true;
        }
        let scope = site["scope"].as_str().and_then(|s| self.class(s, path).ok());
        let Some(caller) = scope else { return false };
        if info.kind == "trait" || self.info[&caller].kind == "trait" {
            return true;
        }
        caller == owner || visibility != "private" && (self.extends(caller, owner) || self.extends(owner, caller))
    }

    /// Rule 1: the declaration the runtime necessarily uses, or why it is not provable.
    fn prove(table: &HashMap<String, Vec<Decl>>, name: &str, path: &str) -> Result<NodeId, &'static str> {
        let Some(decls) = table.get(&name.to_ascii_lowercase()) else {
            return Err("external");
        };
        if let Some(d) = decls.iter().find(|d| d.path == path && !d.conditional) {
            return Ok(d.id);
        }
        if !name.contains('\\') {
            return Err(if decls.iter().all(|d| d.conditional) { "conditional_declaration" } else { "unproven_global" });
        }
        match decls.as_slice() {
            [d] if !d.conditional => Ok(d.id),
            [_] => Err("conditional_declaration"),
            _ => Err("ambiguous"),
        }
    }

    fn function(&self, candidates: &[String], path: &str) -> Result<NodeId, &'static str> {
        // Rule 2: `ns\f` when the repository declares it, else the global `f`.
        let name = match candidates {
            [namespaced, global] => {
                if self.functions.contains_key(&namespaced.to_ascii_lowercase()) {
                    namespaced
                } else {
                    global
                }
            }
            [only] => only,
            _ => return Err("external"),
        };
        Self::prove(&self.functions, name, path)
    }

    fn class(&self, name: &str, path: &str) -> Result<NodeId, &'static str> {
        Self::prove(&self.classes, name, path)
    }

    /// Rule 3: a method of a proven class, its traits, then its parents.
    fn method(&self, class: NodeId, name: &str, path: &str, depth: usize) -> Result<(NodeId, NodeId), &'static str> {
        if depth > 64 {
            return Err("inherited_or_external");
        }
        let info = &self.info[&class];
        let key = name.to_ascii_lowercase();
        if let Some((id, _, _)) = info.methods.get(&key) {
            return Ok((*id, class));
        }
        let mut found = Vec::new();
        for t in &info.traits {
            let t = self.class(t, path).map_err(|_| "inherited_or_external")?;
            if let Ok(hit) = self.method(t, name, path, depth + 1) {
                found.push(hit);
            }
        }
        if !found.is_empty() && info.trait_rules {
            return Err("trait_resolution");
        }
        match found.as_slice() {
            [hit] => return Ok(*hit),
            [_, _, ..] => return Err("ambiguous"),
            [] => {}
        }
        match &info.parent {
            Some(parent) => {
                let parent = self.class(parent, path).map_err(|_| "inherited_or_external")?;
                self.method(parent, name, path, depth + 1)
            }
            None => Err("undefined_method"),
        }
    }
}

fn build_index(graph: &CodeGraph) -> (Index, Vec<NodeId>) {
    let mut index = Index {
        functions: HashMap::new(),
        classes: HashMap::new(),
        info: HashMap::new(),
        returns: HashMap::new(),
        abstract_methods: HashSet::new(),
        by_reference: HashSet::new(),
    };
    let mut callers = Vec::new();
    let mut methods: Vec<(String, String, NodeId, String, bool)> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if p.get_string("language") != Some("php") {
            continue;
        }
        let path = p.get_string("path").unwrap_or("").to_owned();
        let conditional = p.get_bool("php_conditional").unwrap_or(false);
        match node.node_type {
            NodeType::Function => {
                let qualified = p.get_string("qualified_name").unwrap_or("").to_owned();
                if let Some(declared) = p.get_string("php_return_type") {
                    index.returns.insert(id, (declared.to_owned(), path.clone()));
                }
                if p.get_bool("is_abstract") == Some(true) {
                    index.abstract_methods.insert(id);
                }
                if p.get_string("signature").and_then(|s| s.split_once('(')).is_some_and(|(_, list)| list.contains('&')) {
                    index.by_reference.insert(p.get_string("name").unwrap_or("").to_ascii_lowercase());
                }
                match p.get_string("parent_class") {
                    Some(class) => methods.push((
                        format!("{class}\u{0}{path}"),
                        p.get_string("name").unwrap_or("").to_ascii_lowercase(),
                        id,
                        p.get_string("visibility").unwrap_or("public").to_owned(),
                        p.get_bool("is_final").unwrap_or(false),
                    )),
                    None => index.functions.entry(qualified.to_ascii_lowercase()).or_default().push(Decl { id, path: path.clone(), conditional }),
                }
            }
            NodeType::Class | NodeType::Interface if p.get_string("php_kind").is_some() => {
                let qualified = p.get_string("qualified_name").unwrap_or("").to_owned();
                index.classes.entry(qualified.to_ascii_lowercase()).or_default().push(Decl { id, path: path.clone(), conditional });
                index.info.insert(
                    id,
                    ClassInfo {
                        kind: p.get_string("php_kind").unwrap_or("class").to_owned(),
                        path: path.clone(),
                        parent: p.get_string("php_parent").map(str::to_owned),
                        interfaces: p.get_string_list_compat("php_interfaces").unwrap_or_default(),
                        properties: p
                            .get_string("php_property_types")
                            .and_then(|s| serde_json::from_str::<HashMap<String, String>>(s).ok())
                            .unwrap_or_default(),
                        private_properties: p.get_string_list_compat("php_private_properties").unwrap_or_default(),
                        traits: p.get_string_list_compat("php_traits").unwrap_or_default(),
                        trait_rules: p.get_bool("php_trait_rules").unwrap_or(false),
                        is_final: p.get_bool("is_final").unwrap_or(false),
                        methods: HashMap::new(),
                    },
                );
            }
            _ => {}
        }
        if p.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    // a method belongs to the class of the same name declared in its own file
    let mut class_of: HashMap<String, NodeId> = HashMap::new();
    for id in index.info.keys() {
        let node = graph.get_node(*id).unwrap();
        let key = format!("{}\u{0}{}", node.properties.get_string("qualified_name").unwrap_or(""), node.properties.get_string("path").unwrap_or(""));
        class_of.insert(key, *id);
    }
    for (key, name, id, visibility, is_final) in methods {
        if let Some(class) = class_of.get(&key) {
            index.info.get_mut(class).unwrap().methods.entry(name).or_insert((id, visibility, is_final));
        }
    }
    callers.sort();
    (index, callers)
}

/// the Extends/Implements edges of every PHP class, interface and enum, synchronised with
/// the current declarations (stale edges removed, missing ones added: the pass is idempotent).
fn inherit(graph: &mut CodeGraph, index: &Index) {
    let mut desired: HashSet<(NodeId, NodeId, EdgeType)> = HashSet::new();
    let kind = |id: NodeId| index.info[&id].kind.as_str();
    for (id, info) in &index.info {
        if let Some(parent) = &info.parent {
            if let Some(target) = index.inherit_target(parent, &info.path).filter(|t| kind(*t) == "class" && *t != *id) {
                desired.insert((*id, target, EdgeType::Extends));
            }
        }
        for name in &info.interfaces {
            if let Some(target) = index.inherit_target(name, &info.path).filter(|t| kind(*t) == "interface" && *t != *id) {
                let edge = if info.kind == "interface" { EdgeType::Extends } else { EdgeType::Implements };
                desired.insert((*id, target, edge));
            }
        }
    }
    let mut stale = Vec::new();
    for (edge_id, edge) in graph.iter_edges() {
        if matches!(edge.edge_type, EdgeType::Extends | EdgeType::Implements)
            && edge.properties.get_string("resolver") == Some(INHERIT_RESOLVER)
            && !desired.remove(&(edge.source_id, edge.target_id, edge.edge_type))
        {
            stale.push(edge_id);
        }
    }
    for edge_id in stale {
        let _ = graph.delete_edge(edge_id);
    }
    let mut missing: Vec<_> = desired.into_iter().collect();
    missing.sort_by_key(|(s, t, e)| (*s, *t, *e == EdgeType::Implements));
    for (source, target, edge) in missing {
        let props = PropertyMap::new().with("resolver", INHERIT_RESOLVER).with("resolved_by", INHERIT_RESOLVER);
        let _ = graph.add_edge(source, target, edge, props);
    }
}

/// PHP: every attribute use
/// (`annotation_uses`, with the class name the parser resolved through the namespace and `use` imports) binds the
/// declaration the runtime would load (rule 1, `Index::class`): `References` owner → that class
/// (`php_attribute_v1`). Recomputed on every pass.
fn attributes(graph: &mut CodeGraph, index: &Index) {
    const RESOLVER: &str = "php_attribute_v1";
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let owners: Vec<(NodeId, String, String)> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("php"))
        .filter_map(|(id, n)| Some((id, n.properties.get_string("path")?.to_owned(), n.properties.get_string("annotation_uses")?.to_owned())))
        .collect();
    let mut edges: std::collections::BTreeMap<(NodeId, NodeId), (String, std::collections::BTreeSet<String>)> = Default::default();
    for (owner, path, raw) in owners {
        for u in serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default() {
            let (Some(qualified), Some(element)) = (u["qualified"].as_str(), u["element"].as_str()) else { continue };
            let Ok(target) = index.class(qualified, &path) else { continue };
            if target != owner {
                edges.entry((owner, target)).or_insert_with(|| (qualified.to_owned(), Default::default())).1.insert(element.to_owned());
            }
        }
    }
    for ((from, to), (name, elements)) in edges {
        let props = PropertyMap::new()
            .with("resolver", RESOLVER)
            .with("resolved_by", RESOLVER)
            .with("resolution_status", "resolved_static")
            .with("binding", name)
            .with("annotated_elements", elements.into_iter().collect::<Vec<String>>());
        let _ = graph.add_edge(from, to, EdgeType::References, props);
    }
}

pub fn resolve(graph: &mut CodeGraph) {
    let (index, callers) = build_index(graph);
    inherit(graph, &index);
    attributes(graph, &index);
    if callers.is_empty() {
        return;
    }
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("php_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let outcome = resolve_site(&index, &site, &path);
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
                .with("call_site_callee", site["rawCallee"].as_str().unwrap_or("").to_owned())
                .with("call_site_kind", site["kind"].as_str().unwrap_or("").to_owned())
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            if let Some(class) = site["class"].as_str() {
                props = props.with("call_site_qualifier", class.to_owned());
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

/// The class a site's `self`/`parent`/`static` refers to: (class, its info).
fn scope_class<'i>(index: &'i Index, site: &Value, path: &str) -> Result<(NodeId, &'i ClassInfo), &'static str> {
    match site["scope"].as_str() {
        None => Err("no_class_scope"),
        Some("class@anonymous") => Err("dynamic_dispatch"),
        Some(scope) => {
            let class = index.class(scope, path)?;
            let info = &index.info[&class];
            if info.kind == "trait" {
                return Err("dynamic_dispatch"); // the class using the trait is not known
            }
            Ok((class, info))
        }
    }
}

/// The class of `new C` / `C::m()`: `self` and `parent` bind statically, `static` only
/// when no subclass exists (final class or enum).
fn static_class(index: &Index, site: &Value, path: &str) -> Result<NodeId, &'static str> {
    static_class_named(index, site["class"].as_str().unwrap_or(""), site, path)
}

fn static_class_named(index: &Index, class: &str, site: &Value, path: &str) -> Result<NodeId, &'static str> {
    match class {
        "self" => Ok(scope_class(index, site, path)?.0),
        "parent" => {
            let (_, info) = scope_class(index, site, path)?;
            let parent = info.parent.as_deref().ok_or("no_class_scope")?;
            index.class(parent, path).map_err(|_| "inherited_or_external")
        }
        "static" => {
            let (class, info) = scope_class(index, site, path)?;
            if info.is_final { Ok(class) } else { Err("dynamic_dispatch") }
        }
        class => index.class(class, path),
    }
}

fn resolve_site(index: &Index, site: &Value, path: &str) -> Result<(NodeId, &'static str), &'static str> {
    let name = site["rawCallee"].as_str().unwrap_or("");
    match site["kind"].as_str().unwrap_or("") {
        "call" => {
            let candidates: Vec<String> = site["candidates"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            index.function(&candidates, path).map(|id| (id, "php_function_v1"))
        }
        "new" => {
            if site["class"].as_str() == Some("class@anonymous") {
                return Err("anonymous_class");
            }
            let class = static_class(index, site, path)?;
            match index.method(class, "__construct", path, 0) {
                Ok((id, _)) => Ok((id, "php_constructor_v1")),
                Err("undefined_method") => Err("no_constructor"),
                Err(e) => Err(e),
            }
        }
        "static" => {
            let class = static_class(index, site, path)?;
            let (method, owner) = index.method(class, name, path, 0)?;
            // a method the caller cannot see is not called (`__callStatic` may run instead)
            if !index.visible(owner, name, site, path) {
                return Err("visibility");
            }
            Ok((method, "php_static_method_v1"))
        }
        "method" if site["this"].as_bool().unwrap_or(false) => {
            let (class, info) = scope_class(index, site, path)?;
            // not in the hierarchy: a subclass may still define it
            let (method, owner) = match index.method(class, name, path, 0) {
                Err("undefined_method") if !info.is_final => return Err("dynamic_dispatch"),
                other => other?,
            };
            let owner_info = &index.info[&owner];
            let (_, visibility, is_final) = &owner_info.methods[&name.to_ascii_lowercase()];
            if (visibility == "private" && owner == class) || *is_final || info.is_final {
                Ok((method, "php_this_method_v1"))
            } else {
                Err("dynamic_dispatch")
            }
        }
        // an invocant with a static type derived from declarations
        "method" if site["receiver"].is_object() && site["inClosure"].as_bool() != Some(true) => {
            // `f($x); $x->m()` with `f(&$x)` in the repository: `$x` may be another object
            if site["passedTo"].as_array().into_iter().flatten().filter_map(|f| f.as_str()).any(|f| f.is_empty() || index.by_reference.contains(f)) {
                return Err("passed_by_reference");
            }
            let class = index.type_of(&site["receiver"], site, path, 0)?;
            let info = &index.info[&class];
            match info.kind.as_str() {
                "interface" => return Err("interface_dispatch"),
                "trait" => return Err("dynamic_dispatch"),
                _ => {}
            }
            let (method, owner) = index.method(class, name, &info.path, 0)?;
            if index.abstract_methods.contains(&method) {
                return Err("interface_dispatch");
            }
            // a method the caller cannot see is not called (`__call` may run instead)
            if !index.visible(owner, name, site, path) {
                return Err("visibility");
            }
            Ok((method, "php_typed_receiver_v1"))
        }
        _ => Err("dynamic_dispatch"),
    }
}

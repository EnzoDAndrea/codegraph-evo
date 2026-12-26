// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the method a Rust receiver chain calls. The parser writes the chain (source, steps, method); this module types
//! the source, follows each step through repository types and the standard containers, and names the method only
//! when every step is proven unique. Anything else keeps the site open.
use super::*;

/// A standard container around the repository type, outermost first.
#[derive(Clone, Debug)]
struct Wrap {
    name: &'static str,
    /// `Result<T, E>`: the error type when it is a repository type.
    err: Option<Box<Ty>>,
}

/// A receiver type: the repository type(s) — one struct/enum/union, or the repository traits bounding a trait
/// object / type parameter — inside the containers `wraps`.
#[derive(Clone, Debug)]
struct Ty {
    nodes: Vec<NodeId>,
    wraps: Vec<Wrap>,
}

impl Ty {
    fn plain(node: NodeId) -> Self {
        Ty { nodes: vec![node], wraps: Vec::new() }
    }
    fn first(&self) -> Option<&'static str> {
        self.wraps.first().map(|w| w.name)
    }
    fn replace_first(&mut self, name: &'static str) {
        self.wraps[0] = Wrap { name, err: None };
    }
}

/// Where a written type is read: the call site (its context and the method owner), or the item that declares it
/// (a fn's return type, a struct's field) with the type `Self` stands for.
#[derive(Clone, Copy)]
enum At<'a> {
    Site(&'a Ctx, &'a str),
    Item(NodeId, Option<NodeId>),
}

const DEREF: &[&str] = &["Arc", "Rc", "Box"];
const LOCKS: &[&str] = &["RwLock", "Mutex", "RefCell"];
/// collections whose element type is the first generic argument.
const COLLECTIONS: &[&str] = &["Vec", "VecDeque", "HashSet", "BTreeSet", "[]"];
const ALL_WRAPS: &[&str] = &["Arc", "Rc", "Box", "Option", "Result", "RwLock", "Mutex", "RefCell", "Vec", "VecDeque", "HashSet", "BTreeSet", "[]", "Iter"];

/// iterator adapters that keep the element type.
const ITER_KEEP: &[&str] = &[
    "filter", "rev", "skip", "take", "peekable", "cloned", "copied", "by_ref", "skip_while", "take_while", "inspect", "fuse",
    "step_by",
];
/// Iterator methods returning `Option<element>`.
const ITER_OPTION: &[&str] = &["next", "next_back", "last", "nth", "nth_back", "find", "max_by_key", "min_by_key", "max_by", "min_by", "max", "min", "peek"];
/// Iterator methods whose last-argument closure receives the element.
const ITER_CLOSURE: &[&str] = &[
    "map", "filter", "for_each", "any", "all", "find", "position", "rposition", "filter_map", "flat_map", "take_while",
    "skip_while", "inspect", "max_by_key", "min_by_key", "find_map", "map_while", "try_for_each", "partition",
];
/// Collection methods whose last-argument closure receives the element.
const COLLECTION_CLOSURE: &[&str] = &["retain", "retain_mut", "sort_by_key", "sort_unstable_by_key", "sort_by_cached_key"];
/// Collection methods returning `Option<element>`.
const COLLECTION_OPTION: &[&str] = &[
    "first", "last", "get", "get_mut", "first_mut", "last_mut", "pop", "pop_front", "pop_back", "front", "back", "front_mut",
    "back_mut",
];
/// `Option`/`Result` methods keeping the container and its content.
const OPTION_KEEP: &[&str] = &["as_ref", "as_mut", "as_deref", "as_deref_mut", "clone", "cloned", "copied", "take", "filter", "or", "or_else", "inspect", "xor"];
const RESULT_KEEP: &[&str] = &["as_ref", "as_mut", "as_deref", "as_deref_mut", "clone", "cloned", "copied", "inspect", "inspect_err", "or"];
/// `Option`/`Result` methods returning the content.
const UNWRAPPING: &[&str] = &["unwrap", "expect", "unwrap_or", "unwrap_or_default", "unwrap_or_else", "unwrap_unchecked"];
/// `Option` methods whose last-argument closure receives the content.
const OPTION_CLOSURE: &[&str] = &["map", "and_then", "is_some_and", "is_none_or", "filter", "inspect", "map_or", "map_or_else", "take_if"];
/// `Result` methods whose last-argument closure receives the success / the error value.
const RESULT_OK_CLOSURE: &[&str] = &["map", "and_then", "inspect", "is_ok_and", "map_or", "map_or_else"];
const RESULT_ERR_CLOSURE: &[&str] = &["map_err", "inspect_err", "or_else", "is_err_and", "unwrap_or_else"];

/// The top-level comma-separated generic arguments of `inner` (the text between `<` and `>`).
fn generic_args(inner: &str) -> Vec<String> {
    let (mut depth, mut start, mut out) = (0i32, 0usize, Vec::new());
    for (at, c) in inner.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(inner[start..at].trim().to_owned());
                start = at + 1;
            }
            _ => {}
        }
    }
    out.push(inner[start..].trim().to_owned());
    out.retain(|a| !a.is_empty());
    out
}

/// `A + B + 'a + ?Sized` → the bound paths without generic arguments (lifetimes and `?` bounds dropped).
fn bounds_of(text: &str) -> Vec<String> {
    let (mut depth, mut start, mut parts) = (0i32, 0usize, Vec::new());
    for (at, c) in text.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            '+' if depth == 0 => {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
        .into_iter()
        .map(|p| p.trim().split('<').next().unwrap_or("").trim().to_owned())
        .filter(|p| !p.is_empty() && !p.starts_with('\'') && !p.starts_with('?'))
        .collect()
}

impl PathResolver {
    /// One container layer of a written type: (container, element text, error text for `Result`), or None when the
    /// outermost type is not a known container.
    fn layer(text: &str) -> Option<(&'static str, String, Option<String>)> {
        let rt = Self::bare_type(text).trim();
        if let Some(inner) = rt.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            let elem = generic_args(&inner.replace(';', ",")).into_iter().next()?;
            return Some(("[]", elem, None));
        }
        let open = rt.find('<')?;
        if !rt.ends_with('>') {
            return None;
        }
        let last = rt[..open].trim().rsplit("::").next().unwrap_or("");
        let name = *ALL_WRAPS.iter().find(|w| **w == last && **w != "Iter" && **w != "[]")?;
        let args = generic_args(&rt[open + 1..rt.len() - 1]);
        let first = args.first()?.clone();
        let err = (name == "Result").then(|| args.get(1).cloned()).flatten();
        Some((name, first, err))
    }

    /// The context, owner and generics of an item that declares a written type.
    fn item_site(&self, item: NodeId, graph: &CodeGraph) -> Option<(Ctx, String)> {
        let node = graph.get_node(item).ok()?;
        let p = &node.properties;
        let (path, scope) = (p.get_string("path")?, p.get_string("lexical_scope").unwrap_or(""));
        let ctx = if node.node_type == NodeType::Function { self.ctx(path, scope, p.get_string("name")?)? } else { self.ctx_at(path, scope)? };
        Some((ctx, p.get_string("owner").unwrap_or("").to_owned()))
    }

    /// the repository traits among the bounds of `dyn …` written at `at`.
    fn bound_traits(&self, at: At, text: &str, graph: &CodeGraph) -> Option<Vec<NodeId>> {
        let traits = |ctx: &Ctx| -> Vec<NodeId> {
            let mut out = Vec::new();
            for bound in bounds_of(text) {
                let found = self.targets(ctx, &bound, Ns::Type);
                if let [id] = found[..] {
                    if graph.get_node(id).is_ok_and(|n| n.node_type == NodeType::Interface) {
                        out.push(id);
                    }
                }
            }
            out
        };
        let found = match at {
            At::Site(ctx, _) => traits(ctx),
            At::Item(item, _) => {
                let (ctx, _) = self.item_site(item, graph)?;
                traits(&ctx)
            }
        };
        (!found.is_empty()).then_some(found)
    }

    /// The type a written type text denotes at `at`, through the standard containers (a repository type named like
    /// a container wins).
    fn resolve_written(&self, at: At, text: &str, graph: &CodeGraph, depth: usize) -> Option<Ty> {
        if depth > 8 {
            return None;
        }
        let rt = Self::bare_type(text).trim().to_owned();
        if let Some(bounds) = rt.strip_prefix("dyn ").or_else(|| rt.strip_prefix("impl ")) {
            return self.bound_traits(at, bounds, graph).map(|nodes| Ty { nodes, wraps: Vec::new() });
        }
        if let Some(own) = self.base_type(at, &rt, graph) {
            return Some(Ty::plain(own));
        }
        let (name, elem, err) = Self::layer(&rt)?;
        let mut inner = self.resolve_written(at, &elem, graph, depth + 1)?;
        let err = err.and_then(|e| self.resolve_written(at, &e, graph, depth + 1)).map(Box::new);
        inner.wraps.insert(0, Wrap { name, err });
        Some(inner)
    }

    /// A struct/enum/union a written type (generic arguments ignored) denotes at `at`.
    fn base_type(&self, at: At, text: &str, graph: &CodeGraph) -> Option<NodeId> {
        match at {
            At::Site(ctx, owner) => {
                let base = text.split('<').next().unwrap_or("").trim();
                if base.is_empty() || base.starts_with('[') || base.starts_with('(') {
                    return None;
                }
                self.struct_type(ctx, base, owner, graph)
            }
            At::Item(item, current) => self.written_type(item, text, current, graph),
        }
    }

    /// the method `name` of the receiver types: per type, its only
    /// inherent method (no trait-impl method of that name), else the method of its only `impl Trait for` defining
    /// it; for a trait, its own declaration. Exactly one candidate over all types.
    pub(super) fn method_of(&self, nodes: &[NodeId], name: &str, graph: &CodeGraph) -> Option<Method> {
        let mut found: Vec<Method> = Vec::new();
        for node in nodes {
            // by the type node when its name is not unique in the package
            let Some(list) = self.methods_for(*node, name, graph)? else { continue };
            let inherent: Vec<&Method> = list.iter().filter(|m| !m.1).collect();
            let impls: Vec<&Method> = list.iter().filter(|m| m.1).collect();
            match (inherent.as_slice(), impls.as_slice()) {
                ([one], []) | ([], [one]) => found.push((*one).clone()),
                _ => return None,
            }
        }
        let [one] = found.as_slice() else { return None };
        Some(one.clone())
    }

    /// The type a method returns, read in the method's declaration (`Self` is the receiver type; a trait method
    /// returning `Self` is unknown).
    fn returned(&self, method: &Method, receiver: &Ty, graph: &CodeGraph) -> Option<Ty> {
        let current = match receiver.nodes[..] {
            [one] if graph.get_node(one).is_ok_and(|n| n.node_type == NodeType::Class) => Some(one),
            _ => None,
        };
        self.resolve_written(At::Item(method.0, current), &method.2, graph, 0)
    }

    /// The type of the chain source.
    fn source_type(&self, ctx: &Ctx, source: &Value, owner: &str, graph: &CodeGraph) -> Option<Ty> {
        let free_return = |callee: &str| -> Option<Ty> {
            let targets = self.call_targets(ctx, callee);
            let [f] = targets[..] else { return None };
            let rt = graph.get_node(f).ok()?.properties.get_string("return_type")?.to_owned();
            self.resolve_written(At::Item(f, None), &rt, graph, 0)
        };
        let variant_of = |enum_path: &str, variant: &str| -> Option<NodeId> {
            let t = self.struct_type(ctx, enum_path, owner, graph)?;
            let raw = graph.get_node(t).ok()?.properties.get_string("rust_variants")?.to_owned();
            let variants: Value = serde_json::from_str(&raw).ok()?;
            variants.get(variant).map(|_| t)
        };
        match source["kind"].as_str()? {
            "self" => {
                let ty = self.struct_type(ctx, "Self", owner, graph).or_else(|| {
                    // `self` in a default method of a repository trait
                    let found = self.targets(ctx, owner, Ns::Type);
                    let [t] = found[..] else { return None };
                    graph.get_node(t).ok().filter(|n| n.node_type == NodeType::Interface).map(|_| t)
                })?;
                Some(Ty::plain(ty))
            }
            "type" => Some(Ty::plain(self.struct_type(ctx, source["type"].as_str()?, owner, graph)?)),
            "written" => self.resolve_written(At::Site(ctx, owner), source["type"].as_str()?, graph, 0),
            "free" => {
                let callee = source["callee"].as_str()?;
                if !self.call_targets(ctx, callee).is_empty() {
                    return free_return(callee);
                }
                // `S(…)` with `S` a repository tuple struct
                let t = self.struct_type(ctx, callee, owner, graph)?;
                graph.get_node(t).ok().filter(|n| n.properties.get_string("rust_variants").is_none())?;
                Some(Ty::plain(t))
            }
            "ctor" => {
                // `T { … }`, `E::V { … }`, unit variant `E::V`
                let path: String = source["path"].as_str()?.chars().filter(|c| !c.is_whitespace()).collect();
                if path.contains('<') {
                    return None;
                }
                if source["unit"].as_bool() != Some(true) {
                    if let Some(t) = self.struct_type(ctx, &path, owner, graph) {
                        return Some(Ty::plain(t));
                    }
                }
                let (prefix, variant) = path.rsplit_once("::")?;
                variant_of(prefix, variant).map(Ty::plain)
            }
            "path" => {
                let (path, assoc) = (source["type"].as_str()?, source["assoc"].as_str()?);
                match self.struct_type(ctx, path, owner, graph) {
                    Some(t) => {
                        let list = self.methods_for(t, assoc, graph)?;
                        let inherent = list.map(|m| m.iter().filter(|m| !m.1).count()).unwrap_or(0);
                        if inherent == 0 {
                            if assoc == "default" {
                                // trait `Default`: `fn default() -> Self`
                                return Some(Ty::plain(t));
                            }
                            // `E::V(…)` with `V` a declared variant
                            if list.is_none() {
                                if let Some(e) = variant_of(path, assoc) {
                                    return Some(Ty::plain(e));
                                }
                            }
                        }
                        let m = self.inherent_of(t, assoc, graph)?.clone();
                        self.returned(&m, &Ty::plain(t), graph)
                    }
                    // `a::f(…)`: a free function by its module path
                    None => free_return(&format!("{path}::{assoc}")),
                }
            }
            _ => None,
        }
    }

    /// Auto-deref through `Arc`/`Rc`/`Box` before a method that is not one of the container's own.
    fn deref_for(ty: &mut Ty, method: &str) -> Option<()> {
        while ty.first().is_some_and(|w| DEREF.contains(&w)) {
            if method == "clone" {
                return Some(()); // `Arc::clone`: the same type
            }
            if WRAPPER_OWN_METHODS.contains(&method) {
                return None;
            }
            ty.wraps.remove(0);
        }
        Some(())
    }

    /// One method step on a type: the type the call returns.
    fn method_step(&self, mut ty: Ty, method: &str, settle: &mut bool, graph: &CodeGraph) -> Option<Ty> {
        Self::deref_for(&mut ty, method)?;
        match ty.first() {
            Some(name) if DEREF.contains(&name) => Some(ty), // `Arc::clone`
            Some(lock) if LOCKS.contains(&lock) => {
                let (_, acquire) = LOCK_METHODS.iter().find(|(n, _)| *n == lock)?;
                if !acquire.contains(&method) {
                    return None;
                }
                ty.wraps.remove(0);
                *settle = true;
                Some(ty)
            }
            Some("Option") => {
                if UNWRAPPING.contains(&method) {
                    ty.wraps.remove(0);
                } else if method == "iter" || method == "iter_mut" || method == "into_iter" {
                    ty.replace_first("Iter");
                } else if method == "ok_or" || method == "ok_or_else" {
                    ty.replace_first("Result");
                } else if !OPTION_KEEP.contains(&method) {
                    return None;
                }
                Some(ty)
            }
            Some("Result") => {
                if UNWRAPPING.contains(&method) {
                    ty.wraps.remove(0);
                } else if method == "ok" {
                    ty.replace_first("Option");
                } else if matches!(method, "err" | "unwrap_err" | "expect_err") {
                    let err = *ty.wraps[0].err.clone()?;
                    let mut e = err;
                    if method == "err" {
                        e.wraps.insert(0, Wrap { name: "Option", err: None });
                    }
                    return Some(e);
                } else if method == "map_err" {
                    ty.wraps[0].err = None;
                } else if !RESULT_KEEP.contains(&method) {
                    return None;
                }
                Some(ty)
            }
            Some(c) if COLLECTIONS.contains(&c) => {
                if matches!(method, "iter" | "iter_mut" | "into_iter" | "drain") {
                    ty.replace_first("Iter");
                } else if COLLECTION_OPTION.contains(&method) {
                    ty.replace_first("Option");
                } else if !matches!(method, "clone" | "to_vec" | "to_owned") {
                    return None;
                }
                Some(ty)
            }
            Some("Iter") => {
                if ITER_OPTION.contains(&method) {
                    ty.replace_first("Option");
                } else if !ITER_KEEP.contains(&method) {
                    return None;
                }
                Some(ty)
            }
            Some(_) => None,
            None => match self.method_of(&ty.nodes, method, graph) {
                Some(m) => self.returned(&m, &ty, graph),
                // `Clone::clone` / `ToOwned::to_owned` (`T: Clone`) of a concrete type
                None if matches!(method, "clone" | "to_owned") && self.no_method(&ty, method, graph) => Some(ty),
                None => None,
            },
        }
    }

    /// The concrete type has no repository method `name` (inherent or trait impl).
    fn no_method(&self, ty: &Ty, name: &str, graph: &CodeGraph) -> bool {
        let [node] = ty.nodes[..] else { return false };
        if !graph.get_node(node).is_ok_and(|n| n.node_type == NodeType::Class) {
            return false;
        }
        matches!(self.methods_for(node, name, graph), Some(None))
    }

    /// the type a closure passed last to `adapter` receives.
    fn closure_param(&self, mut ty: Ty, adapter: &str) -> Option<Ty> {
        Self::deref_for(&mut ty, adapter)?;
        let ok = match ty.first()? {
            "Iter" => ITER_CLOSURE.contains(&adapter),
            c if COLLECTIONS.contains(&c) => COLLECTION_CLOSURE.contains(&adapter),
            "Option" => OPTION_CLOSURE.contains(&adapter),
            "Result" if RESULT_OK_CLOSURE.contains(&adapter) => true,
            "Result" if RESULT_ERR_CLOSURE.contains(&adapter) => return ty.wraps[0].err.clone().map(|e| *e),
            _ => false,
        };
        if !ok {
            return None;
        }
        ty.wraps.remove(0);
        Some(ty)
    }

    /// `E::V(…, x, …)` on a repository enum: the type of the positional field `index`.
    fn variant_field(&self, ty: &Ty, ctor: &str, index: usize, graph: &CodeGraph) -> Option<Ty> {
        let [node] = ty.nodes[..] else { return None };
        if !ty.wraps.is_empty() {
            return None;
        }
        let n = graph.get_node(node).ok()?;
        let variants: Value = serde_json::from_str(n.properties.get_string("rust_variants")?).ok()?;
        let name = n.properties.get_string("name")?;
        let (prefix, variant) = ctor.rsplit_once("::").unwrap_or(("", ctor));
        let head = prefix.rsplit("::").next().unwrap_or("");
        if !prefix.is_empty() && head != name && head != "Self" {
            return None;
        }
        let field = variants.get(variant)?.as_array()?.get(index)?.as_str()?.to_owned();
        self.resolve_written(At::Item(node, Some(node)), &field, graph, 0)
    }

    /// the repository type a construction `S(…)` / `a::S(…)` (tuple struct, no function of
    /// that name) or `E::V(…)` (declared variant, no associated item `V`) builds.
    pub(super) fn constructor_target(&self, ctx: &Ctx, callee: &str, owner: &str, graph: &CodeGraph) -> Option<NodeId> {
        let callee: String = callee.chars().filter(|c| !c.is_whitespace()).collect();
        if callee.contains('<') || !self.call_targets(ctx, &callee).is_empty() {
            return None;
        }
        if let Some(t) = self.struct_type(ctx, &callee, owner, graph) {
            return graph.get_node(t).ok().filter(|n| n.properties.get_string("rust_variants").is_none()).map(|_| t);
        }
        let (prefix, variant) = callee.rsplit_once("::")?;
        let t = self.struct_type(ctx, prefix, owner, graph)?;
        if self.methods_for(t, variant, graph)?.is_some() {
            return None;
        }
        let raw = graph.get_node(t).ok()?.properties.get_string("rust_variants")?.to_owned();
        let variants: Value = serde_json::from_str(&raw).ok()?;
        variants.get(variant)?;
        // the `EnumVariant` node of `V` contained by the enum, when the graph has one
        let nodes: Vec<NodeId> = graph
            .get_neighbors_by_edge_type(t, codegraph::Direction::Outgoing, codegraph::EdgeType::Contains)
            .unwrap_or_default()
            .into_iter()
            .filter(|id| graph.get_node(*id).is_ok_and(|n| n.node_type == codegraph::NodeType::EnumVariant && n.properties.get_string("name") == Some(variant)))
            .collect();
        match nodes.as_slice() {
            [] => Some(t),
            [one] => Some(*one),
            _ => None,
        }
    }

    pub(super) fn chain_target(&self, ctx: &Ctx, chain: &Value, owner: &str, graph: &CodeGraph) -> Option<NodeId> {
        let mut ty = self.source_type(ctx, &chain["source"], owner, graph)?;
        let steps = chain["steps"].as_array()?;
        if steps.len() > 32 {
            return None;
        }
        // `settle` after a lock/borrow method: one `.await`, `.unwrap()`, `.expect()` or `?`
        // may follow (tokio, std, `try_*`), or none (parking_lot)
        let mut settle = false;
        for step in steps {
            let method = step["method"].as_str();
            let awaited = step["await"].as_bool() == Some(true);
            let tried = step["try"].as_bool() == Some(true);
            if awaited || tried || matches!(method, Some("unwrap" | "expect")) {
                if settle {
                    settle = false;
                    continue;
                }
                if awaited {
                    if ty.wraps.is_empty() {
                        continue; // the written return type of an `async fn` is already its output
                    }
                    return None;
                }
                if tried {
                    if !matches!(ty.first(), Some("Option" | "Result")) {
                        return None;
                    }
                    ty.wraps.remove(0);
                    continue;
                }
            }
            settle = false;
            ty = if let Some(method) = method {
                self.method_step(ty, method, &mut settle, graph)?
            } else if let Some(field) = step["field"].as_str() {
                self.field_step(ty, field, graph)?
            } else if step["index"].as_bool() == Some(true) {
                if !matches!(ty.first(), Some("Vec" | "VecDeque" | "[]")) {
                    return None;
                }
                ty.wraps.remove(0);
                ty
            } else if step["deref"].as_bool() == Some(true) {
                // RS-03: `*x` of a type with a `deref` of its own is another type, unless `x` is a reference: not known here
                if ty.wraps.is_empty() && self.method_of(&ty.nodes, "deref", graph).is_some() {
                    return None;
                }
                ty
            } else if step["elem"].as_bool() == Some(true) {
                Self::deref_for(&mut ty, "into_iter")?;
                if !matches!(ty.first(), Some(c) if COLLECTIONS.contains(&c) || c == "Iter" || c == "Option") {
                    return None;
                }
                ty.wraps.remove(0);
                ty
            } else if let Some(ctor) = step["pattern"].as_str() {
                match (ctor, ty.first()) {
                    ("Some", Some("Option")) | ("Ok", Some("Result")) => {
                        ty.wraps.remove(0);
                        ty
                    }
                    ("Err", Some("Result")) => *ty.wraps[0].err.clone()?,
                    _ => return None,
                }
            } else if let Some(ctor) = step["variant"].as_str() {
                self.variant_field(&ty, ctor, step["index"].as_u64()? as usize, graph)?
            } else if let Some(adapter) = step["closure"].as_str() {
                self.closure_param(ty, adapter)?
            } else {
                return None;
            };
        }
        let method = chain["method"].as_str()?;
        Self::deref_for(&mut ty, method)?;
        if !ty.wraps.is_empty() {
            return None;
        }
        self.method_of(&ty.nodes, method, graph).map(|m| m.0)
    }

    /// A named field read on a concrete repository type: its declared type.
    fn field_step(&self, mut ty: Ty, field: &str, graph: &CodeGraph) -> Option<Ty> {
        while ty.first().is_some_and(|w| DEREF.contains(&w)) {
            ty.wraps.remove(0);
        }
        let [node] = ty.nodes[..] else { return None };
        if !ty.wraps.is_empty() {
            return None;
        }
        let (_, name) = Self::type_key(node, graph)?;
        let fields: Value = serde_json::from_str(graph.get_node(node).ok()?.properties.get_string("rust_fields")?).ok()?;
        let written = fields[field].as_str()?.to_owned();
        let base = Self::bare_type(&written).split('<').next().unwrap_or("").trim().to_owned();
        if base == "Self" || base == name {
            return Some(Ty::plain(node));
        }
        self.resolve_written(At::Item(node, Some(node)), &written, graph, 0)
            .filter(|t| t.nodes != [node] || !t.wraps.is_empty())
    }
}

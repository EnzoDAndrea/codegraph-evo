// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the type of a member call's receiver expression
//! (`receiverExpr`, written by the C++ crate) and the member function the call binds.
//!
//! A type is carried as written (`ns::Box<Item>*`, references and cv dropped) with the scope it is looked up from.
//! Anything the graph does not prove (an `auto`/`decltype` return, a class template on the way, an operator of a
//! class, a type outside the repository, `.`/`->` against the pointer) is unknown and the site stays open.

use std::collections::HashSet;


use codegraph::{CodeGraph, NodeId};
use serde_json::Value;

use super::{parameter_types, plain_name, signature_return, target_namespace, DirectiveIndex, Members, ObjectCv};

const ELEMENTS: [&str; 14] = [
    "google::protobuf::RepeatedPtrField", "google::protobuf::RepeatedField",
    "std::vector", "std::span", "std::array", "std::deque", "std::list", "std::set", "std::unordered_set",
    "std::multiset", "std::initializer_list", "QList", "QVector", "std::forward_list",
];
const MAPS: [&str; 8] = ["google::protobuf::Map", "std::map", "std::unordered_map", "QMap", "absl::flat_hash_map", "absl::node_hash_map", "absl::btree_map", "QHash"];
/// maps whose iterator reaches a `std::pair` of key and value, and Qt maps whose iterator
/// reaches the value
const PAIR_MAPS: [&str; 8] = [
    "google::protobuf::Map",
    "std::map", "std::unordered_map", "std::multimap", "std::unordered_multimap", "absl::flat_hash_map", "absl::node_hash_map", "absl::btree_map",
];
const QT_MAPS: [&str; 4] = ["QMap", "QHash", "QMultiMap", "QMultiHash"];
/// the written type the server gives an iterator of a standard container `C`: `std::__iterator<C>`
const ITERATOR: &str = "std::__iterator";
const ITERATING: [&str; 11] = ["find", "begin", "end", "cbegin", "cend", "rbegin", "rend", "crbegin", "crend", "lower_bound", "upper_bound"];
const POINTERS: [&str; 7] =
    ["std::unique_ptr", "std::shared_ptr", "std::optional", "std::expected", "QPointer", "QSharedPointer", "QScopedPointer"];
/// the smart pointers whose `get()`/`data()` gives the raw pointer
const SMART: [&str; 5] = ["std::unique_ptr", "std::shared_ptr", "QPointer", "QSharedPointer", "QScopedPointer"];

/// a `const` among the words of a written type before its first pointer (`const T*`, `T const&`).
fn written_const(t: &str) -> bool {
    let head = t.split('*').next().unwrap_or(t);
    let mut depth = 0i32;
    let outer: String = head.chars().filter(|c| match c {
        '<' | '(' => { depth += 1; false }
        '>' | ')' => { depth -= 1; false }
        _ => depth == 0,
    }).collect();
    outer.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| w == "const")
}

/// Where a receiver expression is typed: the caller's class and scope, the files the site sees, the site's file
/// and line (for the usings in force).
pub(super) struct TypeContext<'a> {
    pub class: Option<NodeId>,
    pub start: &'a str,
    pub visible: &'a HashSet<String>,
    pub path: &'a str,
    pub line: i64,
    /// the first line of the caller
    pub begin: i64,
    /// the cv of `*this` in the caller
    pub cv: ObjectCv,
    pub directives: &'a DirectiveIndex,
}

impl<'a> TypeContext<'a> {
    /// the reader of types with their template arguments for this place.
    pub(super) fn reader(&'a self, members: &'a Members, graph: &'a CodeGraph) -> super::expressions::Reader<'a> {
        let view = super::instances::View { visible: self.visible, path: self.path, lines: (self.begin, self.line), directives: self.directives };
        super::expressions::Reader::new(super::instances::Types { members, graph, view }, self.class, self.start, self.cv, self)
    }
}

/// A written type without references, cv, attributes and elaborated keywords (`const ts::Node&` -> `ts::Node`).
pub(super) fn normalized(t: &str) -> String {
    let mut s = t.to_owned();
    while let Some(i) = s.find("[[") {
        let Some(j) = s[i..].find("]]") else { break };
        s.replace_range(i..i + j + 2, " ");
    }
    let words: Vec<&str> = s
        .split_whitespace()
        .filter(|w| !matches!(*w, "const" | "volatile" | "typename" | "struct" | "class" | "inline" | "static" | "constexpr" | "virtual" | "explicit" | "friend" | "mutable"))
        .collect();
    let mut out = String::new();
    for w in words {
        let joins = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if out.chars().last().is_some_and(joins) && w.chars().next().is_some_and(joins) {
            out.push(' ');
        }
        out.push_str(w);
    }
    let out = out.replace("const*", "*").replace("*const", "*");
    // (`Box<Q&>` is not `Box<Q>`: the references in the arguments of a class template of the repository stay)
    let kept = !out.starts_with("std::") && out.contains('<');
    let mut depth = 0i32;
    let out: String = out.chars().filter(|c| {
        depth += i32::from(*c == '<') - i32::from(*c == '>');
        *c != '&' || kept && depth > 0
    }).collect();
    out.trim().to_owned()
}

/// `base<args>` -> (`base`, the top-level arguments).
fn template_arguments(t: &str) -> Option<(&str, Vec<String>)> {
    let open = t.find('<')?;
    let inner = t[open + 1..].strip_suffix('>')?;
    let (mut depth, mut current, mut out) = (0i32, String::new(), Vec::new());
    for c in inner.chars() {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut current).trim().to_owned());
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    out.push(current.trim().to_owned());
    Some((t[..open].trim().trim_start_matches("::"), out))
}

impl Members {
    /// the class a written type names from `start`; when the lookup without usings finds
    /// none, through the namespace-scope using-declarations and the using-directives in force (one class).
    pub(super) fn resolve_type_at(&self, written: &str, start: &str, ctx: &TypeContext) -> Option<(NodeId, bool)> {
        if let Some(found) = self.resolve_type(written, start, ctx.visible, 0) {
            return Some(found);
        }
        if written.starts_with("::") {
            return None;
        }
        let base = written.split('<').next().unwrap_or(written);
        let (first, rest) = match base.split_once("::") {
            Some((first, _)) => (first, &written[first.len()..]),
            None => (base, &written[base.len()..]),
        };
        // `n::T` with `n` a namespace alias in force
        if !rest.is_empty() {
            match ctx.directives.alias(ctx.visible, ctx.path, start, first, ctx.line) {
                super::AliasLookup::Namespace(target) => return self.resolve_type(&format!("::{target}{rest}"), "", ctx.visible, 0),
                super::AliasLookup::Open => return None,
                super::AliasLookup::None => {}
            }
        }
        let mut found: Vec<(NodeId, bool)> = Vec::new();
        for (scope, declared) in ctx.directives.declarations_of(ctx.visible, ctx.path, start, first, ctx.line) {
            if let Some(hit) = self.resolve_type(&format!("{declared}{rest}"), &scope, ctx.visible, 0) {
                found.push(hit);
            }
        }
        if let Some(Some(nominated)) = ctx.directives.nominated(ctx.visible, ctx.path, start, ctx.line, "") {
            for (_, namespace) in nominated {
                if let Some(hit) = self.resolve_type(&format!("::{namespace}::{written}"), "", ctx.visible, 0) {
                    found.push(hit);
                }
            }
        }
        // a nested type of a repository base of the caller's class (`const Filter&` in a member of an implementation of
        // an interface declaring `Filter`)
        if found.is_empty() {
            if let Some(class) = ctx.class {
                let mut pending = self.extends.get(&class).cloned().unwrap_or_default();
                let mut seen = HashSet::new();
                while let Some(base) = pending.pop() {
                    if !seen.insert(base) || seen.len() > 64 {
                        continue;
                    }
                    if let Some(name) = self.class_name(base) {
                        if let Some(hit) = self.resolve_type(&format!("::{name}::{written}"), "", ctx.visible, 0) {
                            found.push(hit);
                        }
                    }
                    pending.extend(self.extends.get(&base).cloned().unwrap_or_default());
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        match found[..] {
            [one] => Some(one),
            _ => None,
        }
    }

    /// The qualified name of a repository class (template arguments aside).
    fn class_name(&self, class: NodeId) -> Option<String> {
        self.classes.iter().find_map(|(name, found)| found.iter().any(|(id, _)| *id == class).then(|| name.clone()))
    }

    /// A repository type alias `written` seen from `scope`, followed once: (aliased type, its scope).
    fn expand_alias(&self, written: &str, scope: &str, ctx: &TypeContext) -> Option<(String, String)> {
        if let Some(found) = self.alias_from(written, scope, ctx) {
            return Some(found);
        }
        // `Diagnostics`, `n::Diagnostics` through the usings and namespace aliases in force
        if written.starts_with("::") || written.contains('<') || self.resolve_type(written, scope, ctx.visible, 0).is_some() {
            return None;
        }
        let mut found: Vec<(String, String)> =
            self.free_alternatives(written, ctx).iter().filter_map(|absolute| self.alias_from(absolute.trim_start_matches("::"), "", ctx)).collect();
        found.sort();
        found.dedup();
        let [one] = &found[..] else { return None };
        Some(one.clone())
    }

    fn alias_from(&self, written: &str, scope: &str, ctx: &TypeContext) -> Option<(String, String)> {
        let written = written.trim_start_matches("::");
        for level in super::levels(scope) {
            let key = if level.is_empty() { written.to_owned() } else { format!("{level}::{written}") };
            if self.classes.get(&key).is_some_and(|c| c.iter().any(|(_, f)| ctx.visible.contains(f))) {
                return None;
            }
            let aliases: Vec<&(String, String)> =
                self.aliases.get(&key).into_iter().flatten().filter(|(_, f)| ctx.visible.contains(f)).collect();
            if aliases.is_empty() {
                continue;
            }
            return aliases.iter().all(|a| a.0 == aliases[0].0).then(|| (normalized(&aliases[0].0), target_namespace(&key).to_owned()));
        }
        None
    }

    /// The type `*t`, `t->` reaches: the pointee of a pointer, of a `std::unique_ptr`/`std::shared_ptr`, the value of
    /// a `std::optional`.
    fn pointee(&self, t: &str, scope: &str, ctx: &TypeContext, depth: usize) -> Option<(String, String)> {
        if let Some(inner) = t.strip_suffix('*') {
            return (!inner.ends_with('*')).then(|| (inner.trim().to_owned(), scope.to_owned()));
        }
        if let Some((base, args)) = template_arguments(t).map(|(base, args)| (standard_wrapper(base), args)) {
            // `*it`, `it->` of an iterator of a standard container
            if base == ITERATOR {
                let [container] = args.as_slice() else { return None };
                let (kind, of) = template_arguments(container)?;
                return match of.as_slice() {
                    [key, value, ..] if PAIR_MAPS.contains(&kind) => Some((format!("std::pair<{},{}>", normalized(key), normalized(value)), scope.to_owned())),
                    [_, value, ..] if QT_MAPS.contains(&kind) => Some((normalized(value), scope.to_owned())),
                    [element, ..] if ELEMENTS.contains(&kind) => Some((normalized(element), scope.to_owned())),
                    _ => None,
                };
            }
            if POINTERS.contains(&base) {
                // `std::expected<T, E>`: the value
                let inner = match (base, args.as_slice()) {
                    ("std::expected", [value, _]) => value,
                    (_, [inner]) => inner,
                    _ => return None,
                };
                return Some((normalized(inner), scope.to_owned()));
            }
            return None;
        }
        if depth > 4 {
            return None;
        }
        let (aliased, at) = self.expand_alias(t, scope, ctx)?;
        self.pointee(&aliased, &at, ctx, depth + 1)
    }

    /// The element type of a container `t` (a range `for`, an index); `index`: also the mapped type of a map.
    fn element(&self, t: &str, scope: &str, ctx: &TypeContext, index: bool, depth: usize) -> Option<(String, String)> {
        if let Some((base, args)) = template_arguments(t) {
            if ELEMENTS.contains(&base) {
                return Some((normalized(args.first()?), scope.to_owned()));
            }
            if index && MAPS.contains(&base) {
                return Some((normalized(args.get(1)?), scope.to_owned()));
            }
            return None;
        }
        if depth > 4 || t.ends_with('*') {
            return None;
        }
        let (aliased, at) = self.expand_alias(t, scope, ctx)?;
        self.element(&aliased, &at, ctx, index, depth + 1)
    }

    /// The class an object of type `t` (through `->` when `arrow`) is, and whether it is a class template.
    fn object_class(&self, graph: &CodeGraph, t: &str, scope: &str, arrow: bool, ctx: &TypeContext) -> Option<(NodeId, bool)> {
        let (object, scope) = if arrow {
            match self.pointee(t, scope, ctx, 0) {
                Some(found) => found,
                // `e->m` with `e` of a repository class with `operator->`
                None => {
                    let (to, at) = self.class_operator(graph, t, scope, "operator->", 0, ctx)?;
                    (to.strip_suffix('*')?.trim().to_owned(), at)
                }
            }
        } else {
            if t.ends_with('*') {
                return None;
            }
            (t.to_owned(), scope.to_owned())
        };
        if object.ends_with('*') || object.starts_with("std::") {
            return None;
        }
        let (id, alias_pointer) = self.resolve_type_at(&object, &scope, ctx)?;
        if alias_pointer {
            return None;
        }
        let template = object.contains('<')
            || graph.get_node(id).ok()?.properties.get_string("cpp_member_lookup") == Some("template_class");
        Some((id, template))
    }

    /// the written return type of `operator->` / `operator*` / `operator[]` (`op`, `n`
    /// arguments) of the repository class (not a template) an object of type `t` is.
    fn class_operator(&self, graph: &CodeGraph, t: &str, scope: &str, op: &str, n: usize, ctx: &TypeContext) -> Option<(String, String)> {
        if t.ends_with('*') || t.starts_with("std::") || t.contains('<') {
            return None;
        }
        let (class, alias_pointer) = self.resolve_type_at(t, scope, ctx)?;
        if alias_pointer || graph.get_node(class).ok()?.properties.get_string("cpp_member_lookup") == Some("template_class") {
            return None;
        }
        // the operators are not among the class's member names: the member functions of the class, then of its
        // repository bases, named `op` with `n` parameters
        let mut pending = vec![class];
        let mut seen = HashSet::new();
        while let Some(c) = pending.pop() {
            if !seen.insert(c) || seen.len() > 64 {
                continue;
            }
            let mut found: Vec<(String, String)> = Vec::new();
            for f in self.functions.get(&c).into_iter().flatten() {
                let p = &graph.get_node(*f).ok()?.properties;
                // the written name (`plain_name` would read the `>` of `operator->` as a template argument list)
                let name: String = p.get_string("name").unwrap_or("").split_whitespace().collect();
                if name.rsplit("::").next() != Some(op) {
                    continue;
                }
                let signature = p.get_string("signature")?;
                let (params, _, variadic) = written_parameters(signature, op, &super::comparable)?;
                if params.len() != n || variadic {
                    continue;
                }
                // the operator's node is named without its class: its return type is looked up from the class
                let (ret, _) = self.returned(graph, *f, op)?;
                found.push((ret, plain_name(graph.get_node(c).ok()?.properties.get_string("name")?)));
            }
            if let Some(first) = found.first() {
                return found.iter().all(|t| super::comparable(&t.0) == super::comparable(&first.0)).then(|| first.clone());
            }
            pending.extend(self.extends.get(&c).cloned().unwrap_or_default());
        }
        None
    }

    /// The written type (with its scope) of a receiver expression.
    pub(super) fn expression_type(&self, graph: &CodeGraph, e: &Value, ctx: &TypeContext, depth: usize) -> Option<(String, String)> {
        if depth > 12 {
            return None;
        }
        if e["k"] != "call" {
            return self.expression_type_of(graph, e, ctx, depth);
        }
        // the type of the object and its `const` both ask for the type of the object before it: `w.put(a).put(b)…` doubled at
        // every call of the chain
        let site = (ctx.path.to_owned(), ctx.line, ctx.begin, ctx.class, ctx.start.to_owned());
        let key = (depth, e.to_string());
        {
            let mut chain = self.chain.borrow_mut();
            if chain.0.as_ref() != Some(&site) {
                *chain = (Some(site.clone()), Default::default());
            } else if let Some(found) = chain.1.get(&key) {
                return found.clone();
            }
        }
        let found = self.expression_type_of(graph, e, ctx, depth);
        let mut chain = self.chain.borrow_mut();
        if chain.0.as_ref() == Some(&site) {
            chain.1.insert(key, found.clone());
        }
        found
    }

    fn expression_type_of(&self, graph: &CodeGraph, e: &Value, ctx: &TypeContext, depth: usize) -> Option<(String, String)> {
        if e["k"] == "after" {
            return self.expression_type(graph, &e["e"], ctx, depth + 1);
        }
        let inner = |x: &Value| self.expression_type(graph, x, ctx, depth + 1);
        match e["k"].as_str()? {
            "type" => {
                let written = normalized(e["t"].as_str()?);
                let pointers = e["ptr"].as_u64()? as usize;
                Some((format!("{written}{}", "*".repeat(pointers)), ctx.start.to_owned()))
            }
            "auto" => {
                let (t, scope) = inner(&e["e"])?;
                // `auto*` deduces from a pointer only
                if e["ptr"].as_u64() == Some(1) && !t.ends_with('*') {
                    return None;
                }
                Some((t, scope))
            }
            "address" => inner(&e["e"]).filter(|(t, _)| !t.ends_with('&')).map(|(t, scope)| (format!("{t}*"), scope)),
            "elem" if e["e"]["k"] == "list" => inner(&e["e"]["e"]).filter(|(t, _)| e["ptr"].as_u64() != Some(1) || t.ends_with('*')),
            // (`for (auto& x : array)`)
            "elem" if e["e"]["arr"] == true => inner(&e["e"]).and_then(|(t, scope)| Some((t.strip_suffix('*')?.to_owned(), scope))),
            "elem" => {
                let (t, scope) = inner(&e["e"])?;
                let (element, scope) = self
                    .element(&t, &scope, ctx, false, 0)
                    .or_else(|| self.iterated(graph, &e["e"], &t, &scope, ctx, depth))?;
                if e["ptr"].as_u64() == Some(1) && !element.ends_with('*') {
                    return None;
                }
                Some((element, scope))
            }
            // `c ? a : b`: both branches of one type, or one of them `nullptr` / `T{}`
            "either" => {
                let a = (e["a"]["k"] != "null").then(|| inner(&e["a"])).flatten();
                let b = (e["b"]["k"] != "null").then(|| inner(&e["b"])).flatten();
                match (a, b) {
                    (Some(a), Some(b)) if super::comparable(&a.0) == super::comparable(&b.0) => Some(a),
                    (Some(a), Some(b)) => {
                        let class = |(t, scope): &(String, String)| {
                            let ptr = t.ends_with('*');
                            self.resolve_type_at(t.trim_end_matches(['*', ' ']).trim(), scope, ctx).map(|(id, _)| (id, ptr))
                        };
                        (class(&a).is_some() && class(&a) == class(&b)).then_some(a)
                    }
                    (Some(a), None) if e["b"]["k"] == "null" => Some(a),
                    (None, Some(b)) if e["a"]["k"] == "null" => Some(b),
                    _ => None,
                }
            }
            // `for (auto& [k, v] : map)`
            "key" | "mapped" => {
                let (range, at) = inner(&e["e"])?;
                let (mut t, mut scope) = self.unaliased(range, at, ctx);
                // a sequence of pairs (`std::vector<std::pair<A, B>>`)
                if let Some((element, at)) = self.element(&t, &scope, ctx, false, 0) {
                    (t, scope) = self.unaliased(element, at, ctx);
                }
                let (base, args) = template_arguments(&t)?;
                if !MAPS.contains(&base) && !PAIR_MAPS.contains(&base) && base != "std::pair" {
                    return None;
                }
                let position = usize::from(e["k"].as_str()? == "mapped");
                Some((normalized(args.get(position)?), scope))
            }
            "index" => {
                let (t, scope) = inner(&e["e"])?;
                if let Some(pointee) = t.strip_suffix('*') {
                    return Some((pointee.to_owned(), scope));
                }
                self.element(&t, &scope, ctx, true, 0).or_else(|| self.class_operator(graph, &t, &scope, "operator[]", 1, ctx)).or_else(|| {
                    // a character of a text
                    let (t, _) = self.unaliased(t, scope, ctx);
                    matches!(t.trim_start_matches("::"), "std::string" | "std::string_view" | "string" | "string_view").then(|| ("char".to_owned(), String::new()))
                })
            }
            "deref" => {
                let (t, scope) = inner(&e["e"])?;
                self.pointee(&t, &scope, ctx, 0).or_else(|| self.class_operator(graph, &t, &scope, "operator*", 0, ctx))
            }
            "const" => inner(&e["e"]),
            // a component of `auto [a, b] = e;` with `e` a `std::pair`
            "component" => {
                let (t, scope) = inner(&e["e"])?;
                let (t, scope) = self.unaliased(t, scope, ctx);
                let (base, args) = template_arguments(&t)?;
                (base == "std::pair").then(|| args.get(e["at"].as_u64()? as usize).map(|a| (normalized(a), scope))).flatten()
            }
            // the result of calling a `std::function`, a lambda or an object
            "invoke" => {
                let callable = if e["e"]["k"] == "auto" { &e["e"]["e"] } else { &e["e"] };
                if callable["k"] == "callable" {
                    return self.callable_result(graph, callable, ctx, depth);
                }
                let (t, scope) = inner(&e["e"])?;
                let (t, scope) = self.unaliased(t, scope, ctx);
                if let Some(signature) = t.strip_prefix("std::function<").and_then(|r| r.strip_suffix('>')) {
                    let result = normalized(signature.split('(').next()?);
                    return (!result.is_empty() && result != "void").then_some((result, scope));
                }
                // a pointer to function (`using F = R (*)(int);`): its result is known, its target not
                if let Some((result, _)) = t.split_once("(*)(").or_else(|| t.split_once("(&)(")) {
                    let result = normalized(result);
                    return (!result.is_empty() && result != "void").then_some((result, scope));
                }
                self.class_operator(graph, &t, &scope, "operator()", e["n"].as_u64()? as usize, ctx)
            }
            "operator" => {
                let (t, scope) = inner(&e["e"])?;
                // of two numbers
                if let Some(result) = number_rank(&t).and_then(|_| arithmetic(&t, &inner(&e["r"])?.0)) {
                    return Some((result.to_owned(), String::new()));
                }
                // (the distance of two pointers)
                // (a pointer and a number, a pointer)
                if e["op"] == "operator+" && t.trim_end().ends_with('*') && !t.trim_end().ends_with("char*") {
                    return Some((t, scope));
                }
                if e["op"] == "operator-" && t.trim_end().ends_with('*') {
                    return Some((if inner(&e["r"]).is_some_and(|(r, _)| r.trim_end().ends_with('*')) { "ptrdiff_t".to_owned() } else { t }, scope));
                }
                // (`"a" + s`, `s + "b"`: a string)
                let string = |t: &str| matches!(normalized(t).trim_start_matches("::").trim_end_matches('&').trim(), "std::string" | "string");
                if e["op"] == "operator+" && (string(&t) || t.trim_end().ends_with("char*") && inner(&e["r"]).is_some_and(|(r, _)| string(&r))) {
                    return Some(("std::string".to_owned(), String::new()));
                }
                self.class_operator(graph, &t, &scope, e["op"].as_str()?, 1, ctx)
            }
            // `!x`, `-v`, `~c`
            "unary" => ctx.reader(self, graph).eval(e, depth).map(|v| (normalized(&v.t), String::new())).or_else(|| (e["op"] == "operator!").then(|| ("bool".to_owned(), String::new()))),
            "this" => {
                let class = ctx.class?;
                let name = plain_name(graph.get_node(class).ok()?.properties.get_string("name")?);
                Some((format!("::{name}*"), String::new()))
            }
            "member" => {
                let name = e["name"].as_str()?;
                if let Some(class) = ctx.class {
                    match self.declaring(graph, class, name, 0) {
                        Ok(Some(_)) => return self.field_written(graph, class, name),
                        Ok(None) => {}
                        Err(()) => {
                            let own = graph.get_node(class).ok()?.properties.get_string_list_compat("cpp_member_names").unwrap_or_default();
                            if own.iter().any(|n| n == name) {
                                return self.field_written(graph, class, name);
                            }
                            return None;
                        }
                    }
                }
                self.variable(name, ctx).or_else(|| super::super::cpp_library::object(name).map(|t| (t.to_owned(), String::new())))
            }
            "global" => self.variable(e["name"].as_str()?, ctx),
            "field" => {
                let (t, scope) = inner(&e["e"])?;
                // `it->first` / `it->second`, `p.first` of a `std::pair`
                let pair = if e["arrow"].as_bool()? { self.pointee(&t, &scope, ctx, 0) } else { Some((t.clone(), scope.clone())) };
                if let Some((base, args)) = pair.as_ref().and_then(|(o, _)| template_arguments(o)) {
                    if base == "std::pair" {
                        let at = pair.as_ref()?.1.clone();
                        return match e["name"].as_str()? {
                            "first" => args.first().map(|a| (normalized(a), at)),
                            "second" => args.get(1).map(|a| (normalized(a), at)),
                            _ => None,
                        };
                    }
                }
                if let Some(found) = pair.as_ref().and_then(|(o, _)| super::super::cpp_library::field(o, e["name"].as_str()?)) {
                    return Some((found.to_owned(), String::new()));
                }
                let (class, template) = self.object_class(graph, &t, &scope, e["arrow"].as_bool()?, ctx)?;
                let field = self.field_written(graph, class, e["name"].as_str()?)?;
                if template {
                    let object = if e["arrow"].as_bool()? { self.pointee(&t, &scope, ctx, 0)? } else { (t, scope) };
                    return self.substituted(graph, class, field, &object, ctx);
                }
                Some(field)
            }
            "call" => {
                let (t, scope) = inner(&e["e"])?;
                let name = e["name"].as_str()?;
                if let Some(found) = self.outside_member(&t, &scope, e, ctx) {
                    return found.map(|written| (normalized(&written), String::new()));
                }
                if let Some(found) = self.standard_member(&t, &scope, e["arrow"].as_bool()?, name, ctx) {
                    return found;
                }
                // `w->findChild<T*>(…)`, `v.value<T>()` of a class outside the repository
                let known = self.object_class(graph, &t, &scope, e["arrow"].as_bool()?, ctx);
                if let (None, Some([Value::String(t)])) = (known, e["targs"].as_array().map(Vec::as_slice)) {
                    return matches!(name, "findChild" | "value" | "singletonInstance" | "singleton" | "cast" | "as" | "get" | "to")
                        .then(|| (normalized(t), ctx.start.to_owned()));
                }
                let (class, template) = known?;
                if template {
                    let object = if e["arrow"].as_bool()? { self.pointee(&t, &scope, ctx, 0)? } else { (t, scope) };
                    let n = e["n"].as_u64().map(|n| n as usize)?;
                    let found = self.arity_candidates(graph, class, name, n)?;
                    let all: Vec<(String, String)> = found.iter().map(|id| self.returned(graph, *id, name)).collect::<Option<_>>()?;
                    let first = all.first()?.clone();
                    if !all.iter().all(|t| *t == first) {
                        return None;
                    }
                    return self.substituted(graph, class, first, &object, ctx);
                }
                self.member_return(graph, class, name, e, ctx, depth)
            }
            "free" if e["targs"].is_array() => self.explicit_return(graph, e["f"].as_str()?, e, ctx).map(|(t, scope)| (normalized(&t), scope)),
            "free" => {
                let f = e["f"].as_str()?;
                // an unqualified name in a member: the class's members (also inherited) come first
                if !f.contains("::") {
                    if let Some(class) = ctx.class {
                        match self.declaring(graph, class, f, 0) {
                            // a class with bases the graph does not prove: its own members only
                            Err(()) => {
                                let own = graph.get_node(class).ok()?.properties.get_string_list_compat("cpp_member_names").unwrap_or_default();
                                if own.iter().any(|n| n == f) {
                                    return self.same_return(graph, class, f, e["n"].as_u64()? as usize);
                                }
                            }
                            Ok(Some(declaring)) => {
                                // a call through a data member
                                if self.functions.get(&declaring).into_iter().flatten().all(|id| graph.get_node(*id).ok()
                                    .and_then(|n| n.properties.get_string("name")).map(plain_name).as_deref().and_then(|n| n.rsplit("::").next()) != Some(f)) {
                                    let field = serde_json::json!({"k": "invoke", "e": {"k": "member", "name": f}, "n": e["n"]});
                                    return self.expression_type(graph, &field, ctx, depth + 1);
                                }
                                if let Ok(Some(target)) = self.typed_target(graph, declaring, f, e["n"].as_u64().map(|n| n as usize), None, false, ObjectCv::Unknown) {
                                    return self.returned(graph, target, f);
                                }
                                return self.same_return(graph, declaring, f, e["n"].as_u64()? as usize);
                            }
                            Ok(None) => {}
                        }
                    }
                }
                // `T(…)`: a functional cast to a repository class
                if let Some((_, false)) = self.resolve_type_at(f, ctx.start, ctx) {
                    return Some((f.to_owned(), ctx.start.to_owned()));
                }
                if let Some(written) = self.outside_function(f, ctx) {
                    return Some((normalized(&written), String::new()));
                }
                let Some((ret, scope)) = self.free_return(f, ctx.start, ctx.visible) else {
                    // overloaded free functions: the one the arguments choose
                    if let Some(found) = self.free_overload(graph, f, e, ctx) {
                        return Some(found);
                    }
                    // no function of that name by the plain lookup: through the namespace
                    // aliases, using-directives and using-declarations in force (one type among what they reach)
                    if !f.starts_with("::") && !self.free_name_declared(f, ctx) {
                        let found: Vec<(String, String)> = self
                            .free_alternatives(f, ctx)
                            .into_iter()
                            .filter_map(|absolute| {
                                let mut other = e.clone();
                                other["f"] = Value::String(absolute);
                                self.expression_type(graph, &other, ctx, depth + 1)
                            })
                            .collect();
                        if let Some(first) = found.first() {
                            return found.iter().all(|t| super::comparable(&t.0) == super::comparable(&first.0)).then(|| first.clone());
                        }
                    }
                    // `C::make(…)`: a static member function of a repository class
                    let (class, leaf) = f.rsplit_once("::")?;
                    let (class, pointer) = self.resolve_type_at(class, ctx.start, ctx)?;
                    if pointer || graph.get_node(class).ok()?.properties.get_string("cpp_member_lookup") == Some("template_class") {
                        return None;
                    }
                    let target = self.typed_target(graph, class, leaf, e["n"].as_u64().map(|n| n as usize), None, false, ObjectCv::Unknown).ok()??;
                    return self.returned(graph, target, leaf);
                };
                let ret = normalized(&ret);
                if ret == "auto" {
                    return self.free_auto_return(f, ctx);
                }
                // `template <class T> T id(T x)`: the type of the argument given for `T`
                if let Some(found) = self.deduced_return(graph, f, &ret, e, ctx, depth) {
                    return found;
                }
                if ret.contains("auto") || ret.contains("decltype") {
                    return None;
                }
                Some((ret, scope))
            }
            _ => None,
        }
    }

    /// the class or enumeration generated from a `.proto` file that `written` names from `scope`; a class of
    /// the repository of that name comes first.
    pub(super) fn generated(&self, written: &str, scope: &str, ctx: Option<&TypeContext>) -> Option<String> {
        self.generated_names(written, scope, ctx).into_iter()
            .find_map(|name| self.proto.canonical(&name).or_else(|| self.enums.contains_key(&name).then_some(name)))
    }

    /// the definition an unqualified call of `leaf` binds: `found` by the lookup of its name (key
    /// `qualified`) or by the namespaces of its arguments' types (`associated`), the one that takes the arguments.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn settled(&self, graph: &CodeGraph, found: Vec<NodeId>, qualified: Option<&str>, leaf: &str, site: &Value, ctx: &TypeContext,
        associated: &dyn Fn(&str) -> Vec<NodeId>) -> Vec<NodeId> {
        // the one function of the name must take as many arguments
        let found: Vec<NodeId> = match (found.as_slice(), qualified, site["arguments"].as_u64()) {
            ([one], Some(key), Some(n)) if self.counts(graph, *one, key, leaf, n as usize) == Some(false) => Vec::new(),
            _ => found,
        };
        let Some(n) = site["arguments"].as_u64().map(|n| n as usize).filter(|n| *n > 0) else { return found };
        let Some(types) = self.typed_arguments(graph, &site["argumentTypes"], &site["argumentExprs"], ctx).filter(|t| t.len() == n) else { return found };
        let mut namespaces: Vec<String> = types.iter().flatten().filter_map(|(shown, class)| match class {
            Some(id) => self.class_name(*id).map(|name| target_namespace(&name).to_owned()),
            None => shown.strip_prefix('@').map(|name| target_namespace(name.trim_end_matches(['*', ' '])).to_owned()),
        }).map(|mut space| {
            // (the namespace around a class the type is nested in)
            while self.classes.contains_key(&space) {
                space = target_namespace(&space).to_owned();
            }
            space
        }).collect();
        namespaces.sort();
        namespaces.dedup();
        let mut takes: Vec<NodeId> = Vec::new();
        for namespace in namespaces {
            let key = if namespace.is_empty() { leaf.to_owned() } else { format!("{namespace}::{leaf}") };
            let all = associated(&namespace);
            if all.is_empty() {
                continue;
            }
            // (unknown among several: nothing is decided)
            let Some(one) = self.overload_by_arguments(graph, &all, &key, n, &site["argumentTypes"], &site["argumentExprs"], ctx, true) else {
                if all.iter().all(|id| self.refuses(graph, *id, &key, &types, ctx) == Some(true)) {
                    continue;
                }
                return Vec::new();
            };
            if self.refuses(graph, one, &key, &types, ctx) == Some(false) {
                takes.push(one);
            }
        }
        let own = match (found.as_slice(), qualified) {
            ([one], Some(key)) => match self.refuses(graph, *one, key, &types, ctx) {
                Some(true) => None,
                _ => Some(*one),
            },
            _ => None,
        };
        match (own, takes.as_slice()) {
            (Some(own), []) => vec![own],
            (None, [one]) if found.len() < 2 => vec![*one],
            (None, []) if found.len() >= 2 => found,
            // two functions take the arguments: the one that takes them exactly
            (Some(own), [one]) => match (self.exact(graph, own, qualified.unwrap_or(leaf), &types, ctx), self.exact(graph, *one, leaf, &types, ctx)) {
                (true, false) => vec![own],
                (false, true) => vec![*one],
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// Whether the function takes `n` arguments; the default ones may be written on another declaration of it.
    fn counts(&self, graph: &CodeGraph, id: NodeId, key: &str, leaf: &str, n: usize) -> Option<bool> {
        let read = |id: NodeId| written_parameters(graph.get_node(id).ok()?.properties.get_string("signature")?, leaf, &|t: &str| super::comparable(t));
        let (params, mut required, variadic) = read(id)?;
        if params.iter().any(|p| p.ends_with("...")) {
            return None;
        }
        for (other, _) in self.free_functions.get(key).into_iter().flatten().chain(self.template_functions.get(key).into_iter().flatten()) {
            if let Some((_, least, _)) = read(*other).filter(|(p, ..)| p.len() == params.len()) {
                required = required.min(least);
            }
        }
        Some(required <= n && (n <= params.len() || variadic))
    }

    /// The parameters of a free function as compared with argument types, with the classes they name.
    fn parameters_of(&self, graph: &CodeGraph, id: NodeId, key: &str, ctx: &TypeContext) -> Option<Vec<(String, Option<NodeId>)>> {
        let p = &graph.get_node(id).ok()?.properties;
        let whole = plain_name(p.get_string("qualified_name").or_else(|| p.get_string("name"))?);
        let space = target_namespace(if whole.contains("::") { &whole } else { key }).to_owned();
        let leaf = whole.rsplit("::").next()?.to_owned();
        let (params, ..) = written_parameters(p.get_string("signature")?, &leaf, &|t: &str| t.to_owned())?;
        // (each type is read as written, qualifiers included: `const notation::Registry&` is no other `Registry`)
        Some(params.into_iter().map(|t| {
            let written = normalized(&t);
            let bare = written.trim_end_matches(['*', ' ']);
            let class = self.resolve_type(bare, &space, ctx.visible, 0).map(|(id, _)| id);
            let shown = if class.is_none() { self.generated_text(bare, &written, &space, None) } else { None };
            (shown.unwrap_or_else(|| if class.is_none() { self.parameter(&written, &space).0 } else { super::comparable(&written) }), class)
        }).collect())
    }

    /// Whether the function cannot take one of the arguments (None: its parameters are not read, or it is a template).
    fn refuses(&self, graph: &CodeGraph, id: NodeId, key: &str, types: &[Option<(String, Option<NodeId>)>], ctx: &TypeContext) -> Option<bool> {
        if graph.get_node(id).ok()?.properties.get_string("cpp_template_signature").is_some() {
            return None;
        }
        let params = self.parameters_of(graph, id, key, ctx)?;
        Some(types.iter().zip(&params).any(|(arg, (param, class))| arg.as_ref().is_some_and(|(shown, own)| self.incompatible(graph, shown, *own, param, *class))))
    }

    /// Whether the function takes every argument, all of known type, without a conversion.
    fn exact(&self, graph: &CodeGraph, id: NodeId, key: &str, types: &[Option<(String, Option<NodeId>)>], ctx: &TypeContext) -> bool {
        self.parameters_of(graph, id, key, ctx).is_some_and(|params| params.len() >= types.len() && types.iter().zip(&params)
            .all(|(arg, (param, class))| arg.as_ref().is_some_and(|(shown, own)| self.rank(shown, *own, param, *class) == Some(0) && (own.is_none() || own == class))))
    }

    /// The qualified names `written` may stand for from `scope`, nearest first.
    fn generated_names(&self, written: &str, scope: &str, ctx: Option<&TypeContext>) -> Vec<String> {
        if self.proto.is_empty() && self.enums.is_empty() || written.contains(['<', '(']) {
            return Vec::new();
        }
        let bare = written.trim_start_matches("::");
        if bare.len() != written.len() {
            return vec![bare.to_owned()];
        }
        let mut names: Vec<String> = super::levels(scope).into_iter().map(|l| if l.is_empty() { bare.to_owned() } else { format!("{l}::{bare}") }).collect();
        if let Some(ctx) = ctx {
            names.extend(self.free_alternatives(bare, ctx).into_iter().map(|n| n.trim_start_matches("::").to_owned()));
        }
        names.extend(self.proto.by_package(bare));
        names
    }

    /// The generated type `written` (its pointers included) names, as compared with a parameter type: `@eva::v1::Value*`.
    pub(super) fn generated_text(&self, bare: &str, written: &str, scope: &str, ctx: Option<&TypeContext>) -> Option<String> {
        let name = self.generated(bare, scope, ctx)?;
        Some(format!("@{name}{}", "*".repeat(written.matches('*').count())))
    }

    /// the written result of the member call `e` on an object of type `t`, a generated
    /// class or a library class. Some(None): the class is known, its member is not.
    fn outside_member(&self, t: &str, scope: &str, e: &Value, ctx: &TypeContext) -> Option<Option<String>> {
        let (object, at) = if e["arrow"].as_bool()? { self.pointee(t, scope, ctx, 0)? } else { (t.to_owned(), scope.to_owned()) };
        if object.ends_with('*') || self.resolve_type_at(&object, &at, ctx).is_some() {
            return None;
        }
        let (name, n) = (e["name"].as_str()?, e["n"].as_u64()? as usize);
        let library = |object: &str| super::super::cpp_library::known(object)
            .then(|| super::super::cpp_library::member(object, name, n)).flatten().map(|r| Some(r.to_owned()));
        if let Some(found) = library(&object) {
            return Some(found);
        }
        let (object, at) = self.unaliased(object, at, ctx);
        let generated = self.generated(&object, &at, Some(ctx));
        match generated {
            Some(class) => Some(self.proto.member(&class, name, n).map(str::to_owned)),
            None => library(&object),
        }
    }

    /// The written result of a function of generated code or of a library, or the type `f(…)` constructs.
    fn outside_function(&self, f: &str, ctx: &TypeContext) -> Option<String> {
        for name in self.generated_names(f, ctx.start, Some(ctx)) {
            if let Some(class) = self.proto.canonical(&name) {
                return Some(format!("::{class}"));
            }
            if let Some(result) = self.proto.function(&name) {
                return Some(result.to_owned());
            }
        }
        // (a copy of the library may be in the repository, its functions templates without a written result)
        if matches!(f.trim_start_matches("::"), "fmt::format" | "fmt::to_string" | "std::format" | "std::to_string" | "absl::StrCat" | "absl::StrFormat") {
            return Some("std::string".to_owned());
        }
        // (`using path = std::filesystem::path;`)
        let (aliased, _) = self.unaliased(f.to_owned(), ctx.start.to_owned(), ctx);
        if aliased != f && super::super::cpp_library::known(&aliased) {
            return Some(aliased);
        }
        if self.free_name_declared(f, ctx) {
            return None;
        }
        if let Some(called) = self.macro_calls.get(f).filter(|all| all.len() == 1).and_then(|all| all.iter().next()).filter(|called| !called.is_empty() && *called != f) {
            return self.outside_function(called, ctx);
        }
        let library = f.trim_start_matches("::");
        if super::super::cpp_library::known(library) && library != "QDir" {
            return Some(library.to_owned());
        }
        if let Some(library) = self.library_name(f, ctx.start, ctx) {
            return Some(library);
        }
        super::super::cpp_library::function(library).map(str::to_owned)
    }

    /// The result of the free function template `f` whose written type `ret` names a parameter of the template: the type of the
    /// argument whose parameter is that very type (`T`, `const T&`). None: `ret` names no template parameter.
    fn deduced_return(&self, graph: &CodeGraph, f: &str, ret: &str, e: &Value, ctx: &TypeContext, depth: usize) -> Option<Option<(String, String)>> {
        let written = f.trim_start_matches("::");
        let key = super::levels(ctx.start).into_iter().map(|level| if level.is_empty() { written.to_owned() } else { format!("{level}::{written}") })
            .find(|key| self.free_functions.get(key).is_some_and(|all| all.iter().any(|(_, f)| ctx.visible.contains(f))))?;
        let targets: Vec<&NodeId> = self.free_functions.get(&key)?.iter().filter(|(_, f)| ctx.visible.contains(f)).map(|(id, _)| id).collect();
        let word = |text: &str, name: &str| text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| w == name);
        let mut found: Option<(String, String)> = None;
        let mut named = false;
        for id in targets {
            let p = &graph.get_node(*id).ok()?.properties;
            let Some(names) = p.get_string_list_compat("cpp_template_types") else { continue };
            let bare = ret.trim_end_matches(['*', ' ']);
            if !names.iter().any(|n| word(ret, n)) {
                continue;
            }
            named = true;
            let one = || -> Option<(String, String)> {
                names.iter().find(|n| *n == bare)?;
                let position = super::parameter_types(p)?.iter().position(|t| normalized(t).trim_end_matches('&').trim() == bare)?;
                let (t, scope) = self.expression_type(graph, e["args"].as_array()?.get(position)?, ctx, depth + 1)?;
                Some((format!("{}{}", normalized(&t), &ret[bare.len()..]), scope))
            };
            match (one(), &found) {
                (Some(t), None) => found = Some(t),
                (Some(t), Some(f)) if t == *f => {}
                _ => return Some(None),
            }
        }
        named.then_some(found)
    }

    /// the result of `f<A, B>(…)`: the written type of the function templates of that name, `A` and `B` in
    /// the place of their first parameters; one type among them.
    fn explicit_return(&self, graph: &CodeGraph, f: &str, e: &Value, ctx: &TypeContext) -> Option<(String, String)> {
        let given: Vec<&str> = e["targs"].as_array()?.iter().map(Value::as_str).collect::<Option<_>>()?;
        let n = e["n"].as_u64()? as usize;
        let written = f.trim_start_matches("::");
        let visible = |key: &String| self.template_functions.get(key).is_some_and(|all| all.iter().any(|(_, f)| ctx.visible.contains(f)));
        let mut keys: Vec<String> = super::levels(if f.starts_with("::") { "" } else { ctx.start }).into_iter()
            .map(|level| if level.is_empty() { written.to_owned() } else { format!("{level}::{written}") }).filter(|k| visible(k)).take(1).collect();
        if keys.is_empty() {
            keys = self.free_alternatives(f, ctx).into_iter().map(|k| k.trim_start_matches("::").to_owned()).filter(|k| visible(k)).collect();
        }
        let [key] = &keys[..] else { return None };
        let leaf = key.rsplit("::").next()?;
        let mut found: Option<String> = None;
        for (id, _) in self.template_functions.get(key)?.iter().filter(|(_, f)| ctx.visible.contains(f)) {
            let p = &graph.get_node(*id).ok()?.properties;
            // (a template that takes other arguments is another function)
            if p.get_string("cpp_template_signature").is_none() || super::arity(p).is_some_and(|(total, required, variadic)| n < required || n > total && !variadic) {
                continue;
            }
            let names = p.get_string_list_compat("cpp_template_types")?;
            let ret = signature_return(p.get_string("signature")?, leaf)?;
            let mut out = String::new();
            let mut word = String::new();
            for c in ret.chars().chain([' ']) {
                if c.is_ascii_alphanumeric() || c == '_' {
                    word.push(c);
                    continue;
                }
                match names.iter().position(|n| *n == word) {
                    Some(i) => out.push_str(given.get(i)?),
                    None => out.push_str(&word),
                }
                word.clear();
                out.push(c);
            }
            let out = out.trim().to_owned();
            if out.is_empty() || out == "void" || out.contains("auto") || out.contains("decltype") || out.contains("::type") || found.as_ref().is_some_and(|f| *f != out) {
                return None;
            }
            found = Some(out);
        }
        Some((found?, target_namespace(key).to_owned()))
    }

    /// a repository alias of a standard template (`using ValueMap = std::map<…>`) followed to it.
    fn unaliased(&self, mut t: String, mut scope: String, ctx: &TypeContext) -> (String, String) {
        for _ in 0..4 {
            if t.contains('<') || t.ends_with('*') || self.resolve_type_at(&t, &scope, ctx).is_some() {
                break;
            }
            if let Some(library) = super::super::cpp_library::alias(&t) {
                t = library.to_owned();
                break;
            }
            let Some((aliased, at)) = self.expand_alias(&t, &scope, ctx) else {
                if let Some(library) = self.library_name(&t, &scope, ctx) {
                    t = library;
                }
                break;
            };
            t = aliased;
            scope = at;
        }
        (t, scope)
    }

    /// The type a member call `e` on an object of the repository class `class` gives: the overload the receiver's cv and
    /// the arguments choose, or the one type all the overloads accepting them return.
    fn member_return(&self, graph: &CodeGraph, class: NodeId, name: &str, e: &Value, ctx: &TypeContext, depth: usize) -> Option<(String, String)> {
        let n = e["n"].as_u64().map(|n| n as usize)?;
        let types = self.typed_arguments(graph, &e["types"], &e["args"], ctx);
        let cv = self.reached_cv(graph, &e["e"], e["arrow"].as_bool()?, ctx, depth + 1);
        if let Ok(Some(target)) = self.typed_target(graph, class, name, Some(n), types.as_deref(), false, cv) {
            return self.instantiated(graph, target, name, e, ctx);
        }
        let declaring = self.declaring_in(graph, class, name, 0, false).ok()??;
        let found = self.arity_candidates(graph, declaring, name, n)?;
        let all: Vec<(String, String)> = found.iter().map(|id| self.instantiated(graph, *id, name, e, ctx)).collect::<Option<_>>()?;
        let first = all.first()?;
        all.iter().all(|t| super::comparable(&t.0) == super::comparable(&first.0) && t.1 == first.1).then(|| first.clone())
    }

    /// the return type of `target`; of a member template with its explicit arguments
    /// written at the call in place of its type parameters (`tryAs<T>()` returning `const T*`).
    fn instantiated(&self, graph: &CodeGraph, target: NodeId, name: &str, e: &Value, ctx: &TypeContext) -> Option<(String, String)> {
        let p = &graph.get_node(target).ok()?.properties;
        // `s.read([&](const Model& m) { return …; })`: what the function given returns
        if let Some(position) = p.get_int("cpp_returns_call_of") {
            let given = &e["args"][usize::try_from(position).ok()?];
            let given = if given["k"] == "auto" { &given["e"] } else { given };
            return self.callable_result(graph, given, ctx, 1);
        }
        if p.get_string("cpp_template_signature").is_none() {
            return self.returned(graph, target, name);
        }
        let given: Vec<&str> = e["targs"].as_array()?.iter().map(Value::as_str).collect::<Option<_>>()?;
        let names = p.get_string_list_compat("cpp_template_types")?;
        if names.len() != given.len() {
            return None;
        }
        let ret = normalized(&signature_return(p.get_string("signature")?, name)?);
        // only `T`, `T*`: an argument is written in the caller's scope, the rest of the type in the class's
        let bare = ret.trim_end_matches(['*', ' ']);
        let position = names.iter().position(|n| n == bare)?;
        Some((format!("{}{}", normalized(given[position]), &ret[bare.len()..]), ctx.start.to_owned()))
    }

    /// the type `written` in the class template `class` seen from an object of the written
    /// type `object`: a parameter of the template is the argument written for it, a type naming none is itself.
    fn substituted(&self, graph: &CodeGraph, class: NodeId, written: (String, String), object: &(String, String), ctx: &TypeContext) -> Option<(String, String)> {
        let names = graph.get_node(class).ok()?.properties.get_string_list_compat("cpp_template_types")?;
        let object = &self.instance(&object.0, &object.1, ctx);
        let (_, given) = template_arguments(&object.0)?;
        if names.is_empty() || names.len() != given.len() {
            return None;
        }
        let bare = written.0.trim_end_matches(['*', ' ']);
        if let Some(i) = names.iter().position(|n| n == bare) {
            return Some((format!("{}{}", normalized(&given[i]), &written.0[bare.len()..]), object.1.clone()));
        }
        let mentions = written.0.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| names.iter().any(|n| n == w));
        (!mentions).then_some(written)
    }

    /// the result of a lambda: its written result, or the one type its `return` statements give.
    fn callable_result(&self, graph: &CodeGraph, callable: &Value, ctx: &TypeContext, depth: usize) -> Option<(String, String)> {
        if callable["k"] != "callable" {
            return None;
        }
        if let Some(written) = callable["t"].as_str() {
            let written = normalized(written);
            return (!written.contains("auto") && !written.contains("decltype") && written != "void").then(|| (written, ctx.start.to_owned()));
        }
        let all: Vec<(String, String)> =
            callable["returns"].as_array()?.iter().map(|r| self.expression_type(graph, r, ctx, depth + 1)).collect::<Option<_>>()?;
        let first = all.first()?;
        all.iter().all(|t| super::comparable(&t.0) == super::comparable(&first.0)).then(|| first.clone())
    }

    /// the element of a range `for` over a repository class: what its `begin()` points to.
    fn iterated(&self, graph: &CodeGraph, range: &Value, t: &str, scope: &str, ctx: &TypeContext, depth: usize) -> Option<(String, String)> {
        let (class, template) = self.object_class(graph, t, scope, false, ctx)?;
        if template {
            return None;
        }
        let call = serde_json::json!({"k": "call", "e": range, "name": "begin", "arrow": false, "n": 0});
        let (iterator, at) = self.member_return(graph, class, "begin", &call, ctx, depth)?;
        self.pointee(&iterator, &at, ctx, 0).or_else(|| self.class_operator(graph, &iterator, &at, "operator*", 0, ctx))
    }

    /// whether the object `e.m` (`arrow`: `e->m`) calls `m` on is `const`; Unknown when the source
    /// does not say.
    pub(super) fn reached_cv(&self, graph: &CodeGraph, e: &Value, arrow: bool, ctx: &TypeContext, depth: usize) -> ObjectCv {
        let found = if arrow { self.pointee_const(graph, e, ctx, depth) } else { self.object_const(graph, e, ctx, depth) };
        match found {
            Some(true) => ObjectCv::Const,
            Some(false) => ObjectCv::Plain,
            None => ObjectCv::Unknown,
        }
    }

    /// The declared cv of the data member `name` of `class`: (reached through `->`, const). `object`: of the object
    /// holding it.
    fn field_const(&self, graph: &CodeGraph, class: NodeId, name: &str, object: ObjectCv) -> Option<(bool, bool)> {
        let own = graph.get_node(class).ok()?.properties.get_string_list_compat("cpp_member_names")?.iter().any(|n| n == name);
        let declaring = if own { class } else { self.declaring(graph, class, name, 0).ok()?? };
        let p = &graph.get_node(declaring).ok()?.properties;
        let fields = p.get_string_list_compat("cpp_field_types")?;
        let kinds: Vec<&String> = fields.iter().filter(|f| f.split('|').next() == Some(name)).collect();
        let [kind] = kinds[..] else { return None };
        let constant = match ObjectCv::field(p, name, object) {
            ObjectCv::Const => true,
            ObjectCv::Plain => false,
            _ => return None,
        };
        Some((kind.split('|').nth(1) == Some("ptr"), constant))
    }

    /// the lambda whose result the member call `e` gives (without a written result).
    fn passed_callable<'e>(&self, graph: &CodeGraph, e: &'e Value, ctx: &TypeContext, depth: usize) -> Option<&'e Value> {
        let (t, scope) = self.expression_type(graph, &e["e"], ctx, depth + 1)?;
        let (class, template) = self.object_class(graph, &t, &scope, e["arrow"].as_bool()?, ctx)?;
        if template {
            return None;
        }
        let name = e["name"].as_str()?;
        let declaring = self.declaring_in(graph, class, name, 0, false).ok()??;
        let [target] = self.arity_candidates(graph, declaring, name, e["n"].as_u64()? as usize)?[..] else { return None };
        let position = graph.get_node(target).ok()?.properties.get_int("cpp_returns_call_of")?;
        let given = &e["args"][usize::try_from(position).ok()?];
        let given = if given["k"] == "auto" { &given["e"] } else { given };
        (given["k"] == "callable" && given["returns"].is_array()).then_some(given)
    }

    /// The written return types of what a call expression may bind, references and cv kept.
    fn written_returns(&self, graph: &CodeGraph, e: &Value, ctx: &TypeContext, depth: usize) -> Option<Vec<String>> {
        match e["k"].as_str()? {
            "call" => {
                let (t, scope) = self.expression_type(graph, &e["e"], ctx, depth + 1)?;
                let arrow = e["arrow"].as_bool()?;
                if let Some(found) = self.outside_member(&t, &scope, e, ctx) {
                    return Some(vec![found?]);
                }
                let (class, template) = self.object_class(graph, &t, &scope, arrow, ctx)?;
                if template {
                    return None;
                }
                let name = e["name"].as_str()?;
                let n = e["n"].as_u64()? as usize;
                let types = self.typed_arguments(graph, &e["types"], &e["args"], ctx);
                let cv = self.reached_cv(graph, &e["e"], arrow, ctx, depth + 1);
                let found = match self.typed_target(graph, class, name, Some(n), types.as_deref(), false, cv) {
                    Ok(Some(target)) => vec![target],
                    _ => self.arity_candidates(graph, self.declaring_in(graph, class, name, 0, false).ok()??, name, n)?,
                };
                // a deduced return type says nothing of its cv
                found.iter().map(|id| signature_return(graph.get_node(*id).ok()?.properties.get_string("signature")?, name)
                    .filter(|t| !t.contains("auto") && !t.contains("decltype"))).collect()
            }
            "free" if e["targs"].is_array() => self.explicit_return(graph, e["f"].as_str()?, e, ctx).map(|(t, _)| vec![t]),
            "free" => {
                let f = e["f"].as_str()?;
                // a name the caller's class may declare is a member
                if let Some(class) = ctx.class.filter(|c| !f.contains("::") && !matches!(self.declaring(graph, *c, f, 0), Ok(None))) {
                    let declaring = self.declaring_in(graph, class, f, 0, false).ok()??;
                    let types = self.typed_arguments(graph, &e["types"], &e["args"], ctx);
                    if let Ok(Some(target)) = self.typed_target(graph, declaring, f, e["n"].as_u64().map(|n| n as usize), types.as_deref(), false, ctx.cv) {
                        return signature_return(graph.get_node(target).ok()?.properties.get_string("signature")?, f).filter(|t| !t.contains("auto") && !t.contains("decltype")).map(|t| vec![t]);
                    }
                    return self.arity_candidates(graph, declaring, f, e["n"].as_u64()? as usize)?.iter()
                        .map(|id| signature_return(graph.get_node(*id).ok()?.properties.get_string("signature")?, f).filter(|t| !t.contains("auto") && !t.contains("decltype"))).collect();
                }
                if let Some(written) = self.outside_function(f, ctx) {
                    return Some(vec![written]);
                }
                if let Some((written, _)) = self.free_return(f, ctx.start, ctx.visible) {
                    return Some(vec![written]).filter(|t| !t[0].contains("auto") && !t[0].contains("decltype"));
                }
                // (through the usings and the namespace aliases in force, as its type)
                if !f.starts_with("::") && !self.free_name_declared(f, ctx) {
                    let found: Vec<String> = self.free_alternatives(f, ctx).into_iter().filter_map(|absolute| self.free_return(&absolute, "", ctx.visible)).map(|(t, _)| t).collect();
                    if !found.is_empty() {
                        return Some(found).filter(|all| all.iter().all(|t| !t.contains("auto") && !t.contains("decltype")));
                    }
                }
                // `C::make(…)`: a static member function
                let (class, leaf) = f.rsplit_once("::")?;
                let (class, _) = self.resolve_type_at(class, ctx.start, ctx).filter(|(_, pointer)| !pointer)?;
                let declaring = self.declaring_in(graph, class, leaf, 0, false).ok()??;
                self.arity_candidates(graph, declaring, leaf, e["n"].as_u64()? as usize)?.iter()
                    .map(|id| signature_return(graph.get_node(*id).ok()?.properties.get_string("signature")?, leaf).filter(|t| !t.contains("auto") && !t.contains("decltype"))).collect()
            }
            _ => None,
        }
    }

    /// what `name` gives when the overload is not known and every one that takes `n` arguments gives the
    /// same type (its `const` aside).
    fn same_return(&self, graph: &CodeGraph, class: NodeId, name: &str, n: usize) -> Option<(String, String)> {
        let all: Vec<(String, String)> = self.arity_candidates(graph, class, name, n)?.iter().map(|id| self.returned(graph, *id, name)).collect::<Option<_>>()?;
        let first = all.first()?.clone();
        all.iter().all(|t| super::comparable(&t.0) == super::comparable(&first.0) && t.1 == first.1).then_some(first)
    }

    /// what the smart pointer `name` of `class` points to is `const` when its type says so, whatever the
    /// object that holds it. None: no smart pointer.
    fn smart_field_const(&self, graph: &CodeGraph, class: NodeId, name: &str) -> Option<bool> {
        let own = graph.get_node(class).ok()?.properties.get_string_list_compat("cpp_member_names")?.iter().any(|n| n == name);
        let declaring = if own { class } else { self.declaring(graph, class, name, 0).ok()?? };
        let found: Vec<&(String, String)> = self.member_fields.get(&declaring)?.iter().filter(|(n, _)| n == name).collect();
        let [(_, written)] = found[..] else { return None };
        let (base, inner) = written.split_once('<')?;
        let base = normalized(base);
        SMART.contains(&base.trim_start_matches("::")).then(|| inner.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| w == "const"))
    }

    /// Whether the object the expression `e` designates is `const`.
    fn object_const(&self, graph: &CodeGraph, e: &Value, ctx: &TypeContext, depth: usize) -> Option<bool> {
        if e["k"] == "after" {
            return self.object_const(graph, &e["e"], ctx, depth + 1);
        }
        if depth > 12 {
            return None;
        }
        let next = |x: &Value| self.object_const(graph, x, ctx, depth + 1);
        match e["k"].as_str()? {
            "type" if e["ptr"] == 0 => e["c"].as_bool(),
            "const" => Some(true),
            "auto" if e["ptr"] == 0 => match (e["c"].as_bool()?, e["r"].as_bool()?) {
                (true, _) => Some(true),
                (false, false) => Some(false),
                (false, true) => next(&e["e"]),
            },
            "elem" if e["ptr"] == 0 => match (e["c"].as_bool()?, e["r"].as_bool()?) {
                (true, _) => Some(true),
                (false, false) => Some(false),
                (false, true) => self.element_const(graph, &e["e"], ctx, depth),
            },
            "member" => match self.field_const(graph, ctx.class?, e["name"].as_str()?, ctx.cv)? {
                (false, constant) => Some(constant),
                _ => None,
            },
            "field" => {
                let (t, scope) = self.expression_type(graph, &e["e"], ctx, depth + 1)?;
                let arrow = e["arrow"].as_bool()?;
                let (class, template) = self.object_class(graph, &t, &scope, arrow, ctx)?;
                let object = self.reached_cv(graph, &e["e"], arrow, ctx, depth + 1);
                match (template, self.field_const(graph, class, e["name"].as_str()?, object)?) {
                    (false, (false, constant)) => Some(constant),
                    _ => None,
                }
            }
            "deref" => self.pointee_const(graph, &e["e"], ctx, depth + 1),
            "elem" if e["e"]["k"] == "list" => None,
            "index" => {
                let (t, _) = self.expression_type(graph, &e["e"], ctx, depth + 1)?;
                if t.ends_with('*') { self.pointee_const(graph, &e["e"], ctx, depth + 1) } else { self.element_const(graph, &e["e"], ctx, depth) }
            }
            // a lambda without a written result returns a copy
            "call" if self.passed_callable(graph, e, ctx, depth).is_some() => Some(false),
            "call" | "free" => {
                let written = self.written_returns(graph, e, ctx, depth)?;
                let constant = |t: &String| (!t.contains('*')).then(|| written_const(t));
                let first = constant(written.first()?)?;
                written.iter().all(|t| constant(t) == Some(first)).then_some(first)
            }
            _ => None,
        }
    }

    /// Whether the elements of the range or container `e` are `const`: those of an owning standard container follow it,
    /// those of a repository class follow the `begin()` its cv chooses.
    fn element_const(&self, graph: &CodeGraph, e: &Value, ctx: &TypeContext, depth: usize) -> Option<bool> {
        if e["k"] == "after" {
            return self.element_const(graph, &e["e"], ctx, depth + 1);
        }
        let (t, scope) = self.expression_type(graph, e, ctx, depth + 1)?;
        let (t, scope) = self.unaliased(t, scope, ctx);
        if let Some((base, _)) = template_arguments(&t) {
            let owning = (ELEMENTS.contains(&base) && base != "std::span" && base != "std::initializer_list") || MAPS.contains(&base);
            return if owning { self.object_const(graph, e, ctx, depth + 1) } else { None };
        }
        let (class, template) = self.object_class(graph, &t, &scope, false, ctx)?;
        if template {
            return None;
        }
        let cv = self.reached_cv(graph, e, false, ctx, depth + 1);
        let begin = self.typed_target(graph, class, "begin", Some(0), Some(&[]), false, cv).ok()??;
        let written = signature_return(graph.get_node(begin).ok()?.properties.get_string("signature")?, "begin")?;
        written.trim_end().ends_with('*').then(|| written_const(&written))
    }

    /// Whether what the pointer (or handle) `e` points to is `const`.
    fn pointee_const(&self, graph: &CodeGraph, e: &Value, ctx: &TypeContext, depth: usize) -> Option<bool> {
        if e["k"] == "after" {
            return self.pointee_const(graph, &e["e"], ctx, depth + 1);
        }
        if depth > 12 {
            return None;
        }
        let holder = |t: &str| t.split_once('<').is_some_and(|(base, _)| matches!(standard_wrapper(base.trim_start_matches("::")), "std::optional" | "std::expected"));
        match e["k"].as_str()? {
            "this" => match ctx.cv {
                ObjectCv::Const => Some(true),
                ObjectCv::Plain => Some(false),
                _ => None,
            },
            "type" => {
                let written = e["t"].as_str()?;
                if e["ptr"] == 1 {
                    return e["c"].as_bool();
                }
                let (base, _) = template_arguments(written)?;
                match e["ic"].as_bool()? {
                    false if SMART.contains(&base) => Some(false),
                    false if holder(written) => e["c"].as_bool(),
                    _ => None,
                }
            }
            "auto" => {
                if e["ptr"] == 1 && e["c"].as_bool()? {
                    return Some(true);
                }
                let (t, _) = self.expression_type(graph, &e["e"], ctx, depth + 1)?;
                if holder(&t) { self.object_const(graph, e, ctx, depth + 1) } else { self.pointee_const(graph, &e["e"], ctx, depth + 1) }
            }
            "elem" if e["ptr"] == 1 && e["c"] == true => Some(true),
            "elem" if e["e"]["k"] == "list" => self.pointee_const(graph, &e["e"]["e"], ctx, depth + 1),
            "address" => self.object_const(graph, &e["e"], ctx, depth + 1),
            "member" if self.smart_field_const(graph, ctx.class?, e["name"].as_str()?).is_some() => self.smart_field_const(graph, ctx.class?, e["name"].as_str()?),
            "member" => match self.field_const(graph, ctx.class?, e["name"].as_str()?, ctx.cv)? {
                (true, constant) => Some(constant),
                _ => None,
            },
            "field" => {
                let (t, scope) = self.expression_type(graph, &e["e"], ctx, depth + 1)?;
                let arrow = e["arrow"].as_bool()?;
                let (class, template) = self.object_class(graph, &t, &scope, arrow, ctx)?;
                if let Some(constant) = self.smart_field_const(graph, class, e["name"].as_str()?).filter(|_| !template) {
                    return Some(constant);
                }
                let object = self.reached_cv(graph, &e["e"], arrow, ctx, depth + 1);
                match (template, self.field_const(graph, class, e["name"].as_str()?, object)?) {
                    (false, (true, constant)) => Some(constant),
                    _ => None,
                }
            }
            "call" if self.passed_callable(graph, e, ctx, depth).is_some() => {
                let returns = self.passed_callable(graph, e, ctx, depth)?["returns"].as_array()?;
                let first = self.pointee_const(graph, returns.first()?, ctx, depth + 1)?;
                returns.iter().all(|r| self.pointee_const(graph, r, ctx, depth + 1) == Some(first)).then_some(first)
            }
            "call" | "free" => {
                let written = self.written_returns(graph, e, ctx, depth)?;
                let constant = |t: &String| -> Option<bool> {
                    let t = t.trim().trim_end_matches('&').trim_end();
                    if t.ends_with('*') {
                        return (t.matches('*').count() == 1).then(|| written_const(t));
                    }
                    let inner = t.split_once('<')?.1;
                    let base = normalized(t.split('<').next()?);
                    let base = base.trim_start_matches("::");
                    if SMART.contains(&base) {
                        return Some(inner.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| w == "const"));
                    }
                    // `std::optional<T>` by value: the value follows it
                    (holder(&normalized(t)) && !inner.contains("const")).then(|| written_const(t))
                };
                let first = constant(written.first()?)?;
                written.iter().all(|t| constant(t) == Some(first)).then_some(first)
            }
            _ => None,
        }
    }

    /// The written type of the data member `name` of `class` (or of the base declaring it) with the declaring class's
    /// scope; a pointer member (`cpp_field_types` `ptr`) keeps its `*`.
    fn field_written(&self, graph: &CodeGraph, class: NodeId, name: &str) -> Option<(String, String)> {
        // a member the class itself declares is found first, whatever its bases (also outside the repository)
        let own = || -> Option<(NodeId, String)> {
            let p = &graph.get_node(class).ok()?.properties;
            if !p.get_string_list_compat("cpp_member_names")?.iter().any(|n| n == name) {
                return None;
            }
            let found: Vec<&(String, String)> = self.member_fields.get(&class)?.iter().filter(|(n, _)| n == name).collect();
            let [(_, written)] = found[..] else { return None };
            Some((class, written.clone()))
        };
        // one class template in each branch of a group, with other arguments
        let alike = || -> Option<(NodeId, String)> {
            let found: Vec<&str> = self.member_fields.get(&class)?.iter().filter(|(n, _)| n == name).map(|(_, t)| t.as_str()).collect();
            let base = found.first()?.split_once('<')?.0;
            (found.len() > 1 && !base.starts_with("std::") && found.iter().all(|t| t.split_once('<').is_some_and(|(b, _)| b == base) && t.ends_with('>'))).then(|| (class, format!("{base}<?>")))
        };
        let (declaring, written) = self.field_type(graph, class, name).or_else(own).or_else(alike)?;
        let p = &graph.get_node(declaring).ok()?.properties;
        let scope = plain_name(p.get_string("name")?);
        let mut written = normalized(&written);
        let kinds: Vec<String> = p
            .get_string_list_compat("cpp_field_types")
            .unwrap_or_default()
            .into_iter()
            .filter(|f| f.split('|').next() == Some(name))
            .collect();
        // no `cpp_field_types` (a nested class): the written type as is (`.`/`->` against it is checked by the caller)
        match kinds.as_slice() {
            [] => {}
            [kind] => {
                if kind.split('|').nth(1) == Some("ptr") && !written.ends_with('*') && !written.contains('<') {
                    written.push('*');
                }
            }
            // (one in each branch of a group, see `alike`)
            all if written.ends_with("<?>") && all.iter().all(|k| k.split('|').nth(1) == Some("val")) => {}
            _ => return None,
        }
        Some((written, scope))
    }

    /// Whether the plain lookup of `f` from the site finds a free function, a class or an alias of that name at some level.
    fn free_name_declared(&self, f: &str, ctx: &TypeContext) -> bool {
        super::levels(ctx.start).into_iter().any(|level| {
            let key = if level.is_empty() { f.to_owned() } else { format!("{level}::{f}") };
            let class = f.rsplit_once("::").map(|(c, _)| if level.is_empty() { c.to_owned() } else { format!("{level}::{c}") });
            self.returns.contains_key(&key)
                || self.free_functions.contains_key(&key)
                || self.classes.contains_key(&key)
                || self.aliases.contains_key(&key)
                || class.is_some_and(|c| self.classes.contains_key(&c) || self.aliases.contains_key(&c))
        })
    }

    /// the absolute names (`::ns::f`) `f` may name through the namespace alias of its first
    /// segment, the namespaces the using-directives in force nominate, and the using-declarations of its name.
    /// The classes and enumerations of the repository a using-declaration in force brings as `name`.
    fn brought(&self, name: &str, ctx: &TypeContext) -> Vec<String> {
        let mut out: Vec<String> = ctx.directives.declarations_of(ctx.visible, ctx.path, ctx.start, name, ctx.line).into_iter().filter_map(|(scope, written)| {
            super::levels(if written.starts_with("::") { "" } else { &scope }).into_iter()
                .map(|level| if level.is_empty() { written.trim_start_matches("::").to_owned() } else { format!("{level}::{written}") })
                .find(|key| self.enums.contains_key(key) || self.classes.contains_key(key))
        }).collect();
        out.sort();
        out.dedup();
        out
    }

    /// the type of the standard library that `written` names through a namespace alias and a
    /// using-declaration of the namespace it names (`fs::path`, `namespace fs = util::filesystem;`, `using std::filesystem::path;`).
    fn library_name(&self, written: &str, scope: &str, ctx: &TypeContext) -> Option<String> {
        if written.contains(['<', '*']) || written.starts_with("std::") {
            return None;
        }
        let written = written.trim_start_matches("::");
        let leaf = written.rsplit("::").next()?;
        let declared = |space: &str| ctx.directives.declarations_of(ctx.visible, ctx.path, space, leaf, i64::MAX).into_iter()
            .find(|(at, w)| at == space && super::super::cpp_library::known(w)).map(|(_, w)| w.trim_start_matches("::").to_owned());
        match written.split_once("::") {
            None => super::levels(scope).iter().find_map(|level| declared(level)),
            Some((first, rest)) => {
                let target = match ctx.directives.alias(ctx.visible, ctx.path, ctx.start, first, ctx.line) {
                    super::AliasLookup::Namespace(target) => target,
                    super::AliasLookup::Open => return None,
                    // (`namespace fs = std::filesystem;`)
                    super::AliasLookup::None => first.to_owned(),
                };
                let whole = format!("{target}::{rest}");
                if super::super::cpp_library::known(&whole) {
                    return Some(whole);
                }
                let space = whole.rsplit_once("::")?.0;
                super::levels(scope).iter().map(|level| if level.is_empty() { space.to_owned() } else { format!("{level}::{space}") }).find_map(|space| declared(&space))
            }
        }
    }

    fn free_alternatives(&self, f: &str, ctx: &TypeContext) -> Vec<String> {
        let mut out = Vec::new();
        if let Some((first, rest)) = f.split_once("::") {
            match ctx.directives.alias(ctx.visible, ctx.path, ctx.start, first, ctx.line) {
                super::AliasLookup::Namespace(target) => return vec![format!("::{target}::{rest}")],
                super::AliasLookup::Open => return Vec::new(),
                super::AliasLookup::None => {}
            }
            // `Entry::Log` with `using util::Entry;`
            out.extend(self.brought(first, ctx).into_iter().map(|name| format!("::{name}::{rest}")));
        } else {
            for (scope, written) in ctx.directives.declarations_of(ctx.visible, ctx.path, ctx.start, f, ctx.line) {
                if let Some(key) = ctx.directives.declared_function(&scope, &written) {
                    out.push(format!("::{key}"));
                }
            }
            out.extend(self.brought(f, ctx).into_iter().filter(|name| self.enums.contains_key(name)).map(|name| format!("::{name}")));
        }
        match ctx.directives.nominated(ctx.visible, ctx.path, ctx.start, ctx.line, f) {
            Some(Some(namespaces)) => out.extend(namespaces.into_iter().map(|(_, n)| format!("::{n}::{f}"))),
            Some(None) => return Vec::new(),
            None => {}
        }
        out.sort();
        out.dedup();
        out
    }

    /// the type the definitions of the free function `f` with an `auto` return type (seen
    /// from the site, first level of the lookup with any) give: one type.
    fn free_auto_return(&self, f: &str, ctx: &TypeContext) -> Option<(String, String)> {
        let global = f.starts_with("::");
        let written = f.trim_start_matches("::");
        for level in if global { vec![String::new()] } else { super::levels(ctx.start) } {
            let key = if level.is_empty() { written.to_owned() } else { format!("{level}::{written}") };
            let found: Vec<NodeId> =
                self.free_functions.get(&key).into_iter().flatten().filter(|(_, file)| ctx.visible.contains(file)).map(|(id, _)| *id).collect();
            if found.is_empty() {
                continue;
            }
            // the definitions of that name (a declaration the site sees, its definition in a file the site does not see)
            let types: Vec<&(String, String)> =
                self.free_functions.get(&key).into_iter().flatten().filter_map(|(id, _)| self.auto_returns.get(id)).collect();
            let first = types.first()?;
            return types.iter().all(|t| super::comparable(&t.0) == super::comparable(&first.0)).then(|| (*first).clone());
        }
        None
    }

    /// the return type of the free function `f(…)` among overloads with different return
    /// types: the declarations at the first level of the lookup with any (files the site sees), one per parameter list,
    /// chosen by arity and the argument types (ranks).
    fn free_overload(&self, graph: &CodeGraph, f: &str, e: &Value, ctx: &TypeContext) -> Option<(String, String)> {
        let n = e["n"].as_u64()? as usize;
        let global = f.starts_with("::");
        let written = f.trim_start_matches("::");
        let leaf = written.rsplit("::").next()?;
        for level in if global { vec![String::new()] } else { super::levels(ctx.start) } {
            let key = if level.is_empty() { written.to_owned() } else { format!("{level}::{written}") };
            let found: Vec<NodeId> =
                self.free_functions.get(&key).into_iter().flatten().filter(|(_, file)| ctx.visible.contains(file)).map(|(id, _)| *id).collect();
            if found.is_empty() {
                continue;
            }
            let chosen = self.overload_by_arguments(graph, &found, &key, n, &e["types"], &e["args"], ctx, false)?;
            let p = &graph.get_node(chosen).ok()?.properties;
            let ret = normalized(&signature_return(p.get_string("signature")?, leaf)?);
            if ret.is_empty() || ret.contains("auto") || ret.contains("decltype") || ret == "void" {
                return None;
            }
            return Some((ret, target_namespace(&key).to_owned()));
        }
        None
    }

    /// the definition among the overloads `definitions` of the free function `qualified`
    /// a call site's argument expressions choose.
    pub(super) fn free_overload_of(&self, graph: &CodeGraph, definitions: &[NodeId], qualified: &str, site: &Value, ctx: &TypeContext) -> Option<NodeId> {
        let n = site["arguments"].as_u64()? as usize;
        self.overload_by_arguments(graph, definitions, qualified, n, &site["argumentTypes"], &site["argumentExprs"], ctx, true)
    }

    /// One of `found` (declarations or definitions of the free function `key`), one per parameter list, chosen by arity
    /// and the arguments' types (ranks): a candidate better than every other in one argument and no worse in any.
    /// `definitions`: `found` are definitions only, two of one parameter list (internal functions of different files,
    /// platform variants) leave the call open.
    #[allow(clippy::too_many_arguments)]
    fn overload_by_arguments(
        &self,
        graph: &CodeGraph,
        found: &[NodeId],
        key: &str,
        n: usize,
        written_types: &Value,
        exprs: &Value,
        ctx: &TypeContext,
        definitions: bool,
    ) -> Option<NodeId> {
        let leaf = key.rsplit("::").next()?;
        // `template <> void f(uint8_t)` is no overload: the template is chosen, then the specialization
        // whose parameters are the very types given
        let special = |id: &NodeId| graph.get_node(*id).is_ok_and(|n| n.properties.get_string("cpp_template_signature").is_some_and(|s| s.starts_with("template<>")));
        let (specializations, others): (Vec<NodeId>, Vec<NodeId>) = found.iter().copied().partition(|id| special(id));
        if !specializations.is_empty() && !others.is_empty() {
            let one = match others[..] {
                [one] => one,
                _ => self.overload_by_arguments(graph, &others, key, n, written_types, exprs, ctx, definitions)?,
            };
            let types = self.typed_arguments(graph, written_types, exprs, ctx).unwrap_or_default();
            let exact: Vec<NodeId> = specializations.into_iter().filter(|id| types.len() == n && self.exact(graph, *id, key, &types, ctx)).collect();
            return match exact[..] {
                [] => Some(one),
                [special] => Some(special),
                _ => None,
            };
        }
        // one candidate per parameter list (a declaration and its definition), from the written signature
        let mut by_params: Vec<(Vec<String>, NodeId)> = Vec::new();
        let mut templates = false;
        let mut twins = false;
        for id in found {
            let p = &graph.get_node(*id).ok()?.properties;
            let template = p.get_string("cpp_template_signature").is_some();
            let space = target_namespace(key);
            let shown = |t: &str| {
                let bare = normalized(t);
                self.generated_text(bare.trim_end_matches(['*', ' ']), &bare, space, Some(ctx)).unwrap_or_else(|| super::comparable(t))
            };
            let (params, written_required, written_variadic) = written_parameters(p.get_string("signature")?, leaf, &shown)?;
            // the default arguments of a definition may be written on its declaration only: the fewest required
            // arguments of the declarations of the same parameter list
            let mut required = written_required;
            for (other, _) in self.free_functions.get(key).into_iter().flatten() {
                let Some(signature) = graph.get_node(*other).ok().and_then(|n| n.properties.get_string("signature").map(str::to_owned)) else { continue };
                if let Some((other_params, other_required, _)) = written_parameters(&signature, leaf, &shown) {
                    if other_params == params {
                        required = required.min(other_required);
                    }
                }
            }
            let variadic = written_variadic;
            if !(required <= n && (n <= params.len() || variadic)) {
                continue;
            }
            // (`const T&` and `T&&`: decided by what is given,; two templates whose headers ask different
            // things are two functions)
            let written = |id: NodeId| graph.get_node(id).ok().map(|n| (super::written_parameter_types(&n.properties), n.properties.get_string("cpp_template_signature").map(str::to_owned)));
            let asks = |id: NodeId| ctx.reader(self, graph).constrained(id);
            let path = |id: NodeId| graph.get_node(id).ok().and_then(|n| n.properties.get_string("path").map(str::to_owned));
            // (two in one file that ask something, `enable_if<A>` and `enable_if<!A>`: the rules of the language decide between them)
            let two = |other: NodeId| template && asks(other) && asks(*id) && path(other) == path(*id) && !super::per_build(graph, &[other, *id], ctx.path);
            let equal: Vec<NodeId> = by_params.iter().filter(|(x, other)| *x == params && written(*other) == written(*id)).map(|(_, other)| *other).collect();
            let same = by_params.iter().any(|(x, other)| *x == params && written(*other).map(|(types, _)| types) == written(*id).map(|(types, _)| types));
            if !equal.into_iter().all(two) {
                if definitions {
                    return None;
                }
                continue;
            }
            twins |= same;
            templates |= template || params.iter().any(|p| !self.parameter_letters(p).is_empty());
            by_params.push((params, *id));
        }
        let chosen = self.among_listed(graph, &by_params, templates, key, n, written_types, exprs, ctx);
        // (which of the two is meant depends on what they ask: without a sure choice there is no list of alternatives)
        if twins && chosen.is_none() {
            self.possible.borrow_mut().clear();
        }
        chosen
    }

    /// The choice of [`Self::overload_by_arguments`] among functions with different parameter lists.
    #[allow(clippy::too_many_arguments)]
    fn among_listed(&self, graph: &CodeGraph, by_params: &[(Vec<String>, NodeId)], templates: bool, key: &str, n: usize, written_types: &Value, exprs: &Value, ctx: &TypeContext) -> Option<NodeId> {
        Some(match by_params {
                [] => return None,
                // (a function template too, when it alone takes that many arguments)
                [(_, one)] => *one,
                // the rules of the language first; what they leave open is read as before, among what they leave
                _ if !by_params.iter().all(|(x, _)| *x == by_params[0].0) => {
                    let all: Vec<NodeId> = by_params.iter().map(|(_, id)| *id).collect();
                    let values = self.values.borrow().clone();
                    let decided = ctx.reader(self, graph).among(&all, key, n, written_types, exprs, &values);
                    if !templates {
                        match decided {
                            Some(Ok(one)) => return Some(one),
                            _ => return self.among_plain(graph, by_params, key, n, written_types, exprs, ctx).filter(|one| !matches!(&decided, Some(Err(left)) if !left.contains(one))),
                        }
                    }
                    return match decided {
                        Some(Ok(one)) => Some(one),
                        Some(Err(left)) => self.among_templates(graph, by_params, key, written_types, exprs, ctx).filter(|one| left.contains(one)),
                        None => self.among_templates(graph, by_params, key, written_types, exprs, ctx),
                    };
                }
                _ => {
                    self.refine_values(graph, exprs, ctx);
                    let all: Vec<(NodeId, Vec<u8>)> = by_params.iter().map(|(_, id)| (*id, Vec::new())).collect();
                    self.by_value_category(graph, &all)?
                }
            })
    }

    /// The choice among functions that are no templates by the plain ranks of.
    #[allow(clippy::too_many_arguments)]
    fn among_plain(&self, graph: &CodeGraph, by_params: &[(Vec<String>, NodeId)], key: &str, n: usize, written_types: &Value, exprs: &Value, ctx: &TypeContext) -> Option<NodeId> {
        let types = self.typed_arguments(graph, written_types, exprs, ctx)?;
        if types.len() != n {
            return None;
        }
        // with an argument of unknown type, the one overload no known argument excludes
        if types.iter().any(Option::is_none) {
            let left: Vec<NodeId> = by_params
                .iter()
                .filter(|(params, id)| {
                    !types.iter().zip(params).enumerate().any(|(i, (arg, param))| {
                        arg.as_ref().is_some_and(|(arg, class)| {
                            let (param, param_class) = self.parameter_of(graph, *id, i, param, key);
                            self.incompatible(graph, arg, *class, &param, param_class)
                        })
                    })
                })
                .map(|(_, id)| *id)
                .collect();
            let [one] = left[..] else {
                *self.possible.borrow_mut() = left;
                return None;
            };
            return Some(one);
        }
        let mut viable: Vec<(NodeId, Vec<u8>)> = Vec::new();
        for (params, id) in by_params {
            let mut ranks = Vec::new();
            for (i, arg) in types.iter().enumerate() {
                let (arg, arg_class) = arg.as_ref()?;
                let Some(param) = params.get(i) else {
                    ranks.push(3);
                    continue;
                };
                let (param, param_class) = self.parameter_of(graph, *id, i, param, key);
                match self.rank(arg, *arg_class, &param, param_class) {
                    Some(r) => ranks.push(r),
                    None => {
                        ranks.clear();
                        ranks.push(u8::MAX);
                        break;
                    }
                }
            }
            if ranks != [u8::MAX] {
                viable.push((*id, ranks));
            }
        }
        let better = |x: &[u8], y: &[u8]| x.iter().zip(y).all(|(a, b)| a <= b) && x.iter().zip(y).any(|(a, b)| a < b);
        let best: Vec<NodeId> = viable
            .iter()
            .filter(|(id, r)| viable.iter().all(|(other, o)| other == id || better(r, o)))
            .map(|(id, _)| *id)
            .collect();
        Some(match best[..] {
            [one] => one,
            _ => {
                self.refine_values(graph, exprs, ctx);
                self.by_value_category(graph, &super::undominated(&viable))?
            }
        })
    }

    /// [`Members::parameter`] of the parameter `i` of `id`, given as compared: `std::ostream` is no `ostream` of the repository.
    fn parameter_of(&self, graph: &CodeGraph, id: NodeId, i: usize, param: &str, key: &str) -> (String, Option<NodeId>) {
        let written = graph.get_node(id).ok().and_then(|n| super::written_parameter_types(&n.properties)).and_then(|all| all.get(i).cloned());
        match written {
            Some(written) if normalized(&written).starts_with("std::") => (param.to_owned(), None),
            _ => self.parameter(param, key),
        }
    }

    /// `T`, `K`: the names of one capital letter a parameter type mentions, no type of the repository (`struct A {};`).
    fn parameter_letters(&self, param: &str) -> Vec<String> {
        let declared = |w: &str| {
            let named = |k: &String| k.rsplit("::").next() == Some(w);
            self.classes.keys().any(named) || self.enums.keys().any(named) || self.aliases.keys().any(named) || self.alias_nodes.keys().any(named)
        };
        param.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|w| w.len() == 1 && w.as_bytes()[0].is_ascii_uppercase() && !declared(w)).map(str::to_owned).collect()
    }

    /// an overload set with function templates: a template whose parameter `X<T>` cannot be the argument's
    /// type is out, and a function that is no template and takes exactly the given types is preferred to every template.
    fn among_templates(&self, graph: &CodeGraph, by_params: &[(Vec<String>, NodeId)], key: &str, written_types: &Value, exprs: &Value, ctx: &TypeContext) -> Option<NodeId> {
        let types = self.typed_arguments(graph, written_types, exprs, ctx)?;
        // the names of the type parameters of a template; also of one whose `template <…>` a directive separates from the function
        let header = |id: NodeId| -> Option<Vec<String>> {
            let letters = || by_params.iter().find(|(_, x)| *x == id).map(|(params, _)| params.iter().flat_map(|p| self.parameter_letters(p)).collect::<Vec<String>>()).unwrap_or_default();
            let p = &graph.get_node(id).ok()?.properties;
            match p.contains_key("cpp_template_signature") {
                true => Some(p.get_string_list_compat("cpp_template_types").unwrap_or_else(letters)),
                false => Some(letters()).filter(|all| !all.is_empty()),
            }
        };
        let leaf = |t: &str| t.split('<').next().unwrap_or("").rsplit("::").next().unwrap_or("").trim().to_owned();
        // the type an alias stands for, with its arguments
        let whole = |t: &str| -> String {
            let (found, _) = self.unaliased(t.to_owned(), ctx.start.to_owned(), ctx);
            found
        };
        // a standard type, a text or a number; nothing is known of another name: a type parameter of the caller has a type for each
        // instantiation, and neither excludes an overload nor prefers one
        let known = |t: &str| {
            let t = t.trim_end_matches(['*', ' ']).trim_start_matches("::");
            t.starts_with("std::") || t.contains('<') || number_rank(t).is_some()
                || matches!(t, "string" | "string_view" | "wstring" | "size_t" | "char" | "wchar_t" | "void" | "FILE")
        };
        let fits = |params: &[String], id: NodeId| types.iter().zip(params).enumerate().all(|(i, (arg, param))| {
            let Some((arg, class)) = arg else { return true };
            let (param, param_class) = self.parameter_of(graph, id, i, param, key);
            let param = &param;
            if param.contains("(&") && param.ends_with(']') {
                return !self.incompatible(graph, arg, *class, param, param_class);
            }
            // (two pointers to different types, a text for a stream)
            if class.is_none() && param_class.is_none() && !arg.starts_with('@') && (arg.ends_with('*') && param.ends_with('*') && known(arg) && known(param) && param != "void*" && self.rank(arg, None, param, None).is_none() && header(id).is_none_or(|names| !names.iter().any(|n| *n == leaf(param.trim_end_matches('*'))))
                || matches!(leaf(param).as_str(), "ostream" | "wostream" | "istream" | "FILE*") && (arg.ends_with("char*") || leaf(arg) == "string" || leaf(arg) == "string_view" || number_rank(arg).is_some()))
            {
                return false;
            }
            // (two containers of the standard library that are not the same)
            if arg.contains('<') && param.contains('<') && class.is_none() && param_class.is_none() && self.rank(arg, None, param, None).is_none() && leaf(arg) != leaf(param)
                && [leaf(arg), leaf(param)].iter().all(|t| STANDARD_CONTAINERS.contains(&t.as_str())) {
                return false;
            }
            let Some(names) = header(id) else {
                return !self.incompatible(graph, arg, *class, param, param_class);
            };
            // a parameter that names no parameter of the template; a format takes a text only
            if !param.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| names.iter().any(|n| n == w)) && self.incompatible(graph, arg, *class, param, param_class) {
                return false;
            }
            if matches!(leaf(param).as_str(), "format_string" | "wformat_string" | "basic_format_string") && class.is_none() && super::super::cpp_library::settled(arg)
                && !(arg.contains("char") || arg.contains("string")) {
                return false;
            }
            // (an alias may name a type the argument converts to: `format_string<T...>`)
            let alias = || self.aliases.keys().any(|k| k.rsplit("::").next() == Some(leaf(param).as_str())) || self.alias_nodes.keys().any(|k| k.rsplit("::").next() == Some(leaf(param).as_str()));
            if !param.contains('<') || names.iter().any(|n| *n == leaf(param)) || class.is_some() || arg.starts_with('@') || alias() {
                return true;
            }
            let arg = whole(arg.trim_end_matches('*'));
            // (`Owned<Node>`, an alias of `std::unique_ptr<…>`)
            let named = |t: &str| self.aliases.keys().chain(self.alias_nodes.keys()).any(|k| k.rsplit("::").next() == Some(t));
            !known(&arg) || leaf(&arg) == leaf(param) || named(&leaf(&arg))
        });
        self.refine_values(graph, exprs, ctx);
        let binds = |id: NodeId| graph.get_node(id).is_ok_and(|n| super::binds_values(&n.properties, &self.values.borrow()));
        let left: Vec<&(Vec<String>, NodeId)> = by_params.iter().filter(|(params, id)| fits(params, *id) && binds(*id)).collect();
        if let [(_, one)] = left[..] {
            return Some(*one);
        }
        let exact: Vec<NodeId> = left.iter().filter(|(params, id)| header(*id).is_none() && params.len() == types.len() && types.iter().zip(params).enumerate().all(|(i, (arg, param))| {
            let reference = graph.get_node(*id).ok().and_then(|n| super::written_parameter_types(&n.properties)).and_then(|all| all.get(i).cloned()).unwrap_or_default();
            arg.as_ref().is_some_and(|(arg, class)| { let (param, to) = self.parameter_of(graph, *id, i, param, key); self.rank(arg, *class, &param, to) == Some(0) }) && !reference.trim_end().ends_with("&&")
        })).map(|(_, id)| *id).collect();
        if let [one] = exact[..] {
            return Some(one);
        }
        // the one that is viable for sure, never worse than another and better for some argument: `f(format, T&&...)` before
        // `f(locale, format, T&&...)` when the second argument is no format
        let text = |t: &str| t.ends_with("char*") || matches!(leaf(t).as_str(), "string" | "string_view");
        // (viable for sure, best and worst rank it may have)
        let place = |params: &[String], id: NodeId, i: usize| -> (bool, u8, u8) {
            let names = header(id).unwrap_or_default();
            let pack = graph.get_node(id).ok().and_then(|n| n.properties.get_string("cpp_parameter_signature")).is_some_and(|s| s.contains("..."));
            let Some(param) = params.get(i) else { return if pack { (true, 0, 0) } else { (false, 0, 3) } };
            if names.iter().any(|n| n == param) {
                // (`T` beside `Vec<W>` for a `Vec<>`: the other may be the more specialized)
                let same = types[i].as_ref().is_some_and(|(arg, _)| by_params.iter().any(|(theirs, other)| *other != id && theirs.get(i).is_some_and(|p| p.contains('<') && leaf(p) == leaf(arg))));
                return if same { (false, 0, 3) } else { (true, 0, 0) };
            }
            match &types[i] {
                None => (false, 0, 3),
                Some((arg, class)) => match { let (param, to) = self.parameter_of(graph, id, i, param, key); self.rank(arg, *class, &param, to) } {
                    Some(rank) => (true, rank, rank),
                    None if class.is_none() && !arg.starts_with('@') && !known(arg) => (false, 0, 3),
                    None => (text(arg) && leaf(param).contains("string"), 3, 3),
                },
            }
        };
        let best: Vec<NodeId> = left.iter().filter(|(params, id)| (0..types.len()).all(|i| place(params, *id, i).0) && left.iter().filter(|(_, other)| other != id).all(|(theirs, other)| {
            (0..types.len()).all(|i| place(params, *id, i).2 <= place(theirs, *other, i).1.max(place(params, *id, i).1))
                && (0..types.len()).any(|i| place(params, *id, i).2 < place(theirs, *other, i).1)
        })).map(|(_, id)| *id).collect();
        // (the better one may ask what the arguments do not give)
        if let [one] = best[..] {
            if !ctx.reader(self, graph).asks(one) {
                return Some(one);
            }
        }
        *self.possible.borrow_mut() = left.into_iter().map(|(_, id)| *id).collect();
        None
    }

    /// Every member and base of the class is in the graph.
    /// what the syntax alone does not tell: whether the call an argument makes returns a reference, and
    /// whether an lvalue is `const`.
    pub(super) fn refine_values(&self, graph: &CodeGraph, exprs: &Value, ctx: &TypeContext) {
        let values: String = self.values.borrow().chars().enumerate().map(|(i, value)| {
            let e = &exprs[i];
            match value {
                // (`std::string(…)`, `fmt::format(…)`: a value made there)
                '?' if e["k"] == "type" && e["ptr"] == 0 && matches!(e["t"].as_str(), Some("std::string" | "std::string_view")) => 'r',
                '?' if matches!(e["k"].as_str(), Some("call" | "free")) => match self.written_returns(graph, e, ctx, 0) {
                    Some(all) => {
                        let lvalue = |t: &String| t.trim_end().ends_with('&') && !t.trim_end().ends_with("&&");
                        match (all.iter().all(lvalue), all.iter().any(lvalue)) {
                            (true, _) if all.iter().all(|t| written_const(t)) => 'c',
                            (true, _) => 'l',
                            (_, false) => 'r',
                            _ => '?',
                        }
                    }
                    None => '?',
                },
                'l' if !e.is_null() && self.object_const(graph, e, ctx, 0) == Some(true) => 'c',
                other => other,
            }
        }).collect();
        *self.values.borrow_mut() = values;
    }

    fn fully_known(&self, graph: &CodeGraph, class: NodeId) -> bool {
        graph.get_node(class).is_ok_and(|n| {
            (n.properties.get_string("cpp_member_lookup") == Some("proven")
                || n.properties.get_string("cpp_member_lookup") == Some("class_macro") && n.properties.get_bool(super::CLASS_MACROS_PROVEN) == Some(true))
                && n.properties.get_int("cpp_base_count").unwrap_or(i64::MAX) as usize == self.extends.get(&class).map_or(0, Vec::len)
        })
    }

    /// a constructor of the class `to` may take an argument of the settled type `arg`.
    fn converts_from(&self, graph: &CodeGraph, to: NodeId, arg: &str) -> bool {
        let Some(own) = graph.get_node(to).ok().and_then(|n| n.properties.get_string("name").map(plain_name)) else { return true };
        let own = own.rsplit("::").next().unwrap_or(&own).to_owned();
        let object = !(arg.ends_with(['*', ']']) || number_rank(arg).is_some());
        self.functions.get(&to).into_iter().flatten().any(|f| {
            let Ok(node) = graph.get_node(*f) else { return true };
            let p = &node.properties;
            if p.get_string("name").map(plain_name).is_none_or(|n| n.rsplit("::").next() != Some(own.as_str())) {
                return false;
            }
            if super::arity(p).is_some_and(|(total, required, variadic)| required > 1 || total == 0 && !variadic) {
                return false;
            }
            // (`template <class L, ENABLE_IF(sizeof(L::collate) != 0)> C(const L&)`: `L` is a class)
            if let Some(signature) = p.get_string("cpp_template_signature") {
                let first = signature.rsplit_once(">(").map_or("", |(_, params)| params).split([',', ')']).next().unwrap_or("");
                let own = first.trim_start_matches("const ").trim_end_matches('&');
                let written = parameter_types(p).and_then(|all| all.first().cloned()).unwrap_or_default();
                let member = signature.contains(&format!("{own}::"))
                    || p.get_string_list_compat("cpp_member_constraints").is_some_and(|names| names.contains(&written));
                return object || !own.starts_with('#') || !member;
            }
            let Some(param) = parameter_types(p).and_then(|all| all.first().cloned()) else { return true };
            if param == own {
                return false;
            }
            let (param, class) = self.parameter(&param, &own);
            self.rank(arg, None, &param, class).is_some() || class.is_some() || !super::super::cpp_library::settled(&param)
        })
    }

    /// an argument of the repository class `arg_class` never converts to the parameter: another
    /// repository class that is no base of it, without a converting constructor, and no conversion operator on the way.
    pub(super) fn incompatible(&self, graph: &CodeGraph, arg: &str, arg_class: Option<NodeId>, param: &str, param_class: Option<NodeId>) -> bool {
        // generated classes, numbers and strings convert only as `rank` says
        if arg.starts_with('@') || param.starts_with('@') || super::super::cpp_library::apart(arg, param) {
            let plain = |t: &str, class: Option<NodeId>| t.starts_with('@') || class.is_none() && {
                let t = t.trim_end_matches(['*', ' ']);
                super::INTEGRAL.contains(&t) || matches!(t, "bool" | "float" | "double" | "string" | "string_view" | "char" | "size_t")
                    || super::super::cpp_library::known(t) || super::super::cpp_library::known(&format!("std::{t}"))
            };
            return plain(arg, arg_class) && plain(param, param_class) && self.rank(arg, arg_class, param, param_class).is_none();
        }
        let array = param.contains("(&") && param.ends_with(']');
        if array {
            return arg_class.is_some() || arg.contains('<') || matches!(arg, "string" | "string_view" | "locale" | "ostream");
        }
        if arg_class.is_none() && super::super::cpp_library::settled(arg) && !(arg == "int" && param.ends_with('*')) {
            let base = |t: &str| t.split('<').next().unwrap_or("").to_owned();
            return match param_class {
                Some(_) if param.ends_with('*') => true,
                Some(to) => self.fully_known(graph, to) && !self.converts_from(graph, to, arg),
                // (the arguments of two containers may be written with aliases)
                // (a span is made of an array, a container or a text of its elements)
                None if base(param) == "span" => {
                    let element = |t: &str| t.trim_start_matches("const").trim().trim_end_matches(['*', ']', '[', ' ']).to_owned();
                    let of = element(&param[5..param.len() - 1]);
                    super::super::cpp_library::numeric(arg) || arg.ends_with('*')
                        || super::super::cpp_library::settled(&of) && (matches!(arg, "string" | "string_view") && of != "char" || arg.ends_with("[]") && super::super::cpp_library::settled(&element(arg)) && element(arg) != of)
                }
                None => super::super::cpp_library::settled(param) && !(super::super::cpp_library::numeric(arg) && super::super::cpp_library::numeric(param)) && !(arg.contains('<') && base(arg) == base(param)) && self.rank(arg, None, param, None).is_none(),
            };
        }
        let (Some(from), Some(to)) = (arg_class, param_class) else { return false };
        // (two classes of one simple name: the parameter's may be brought by a using of its own file)
        let leaf = |t: &str| t.trim_end_matches(['*', ' ']).split('<').next().unwrap_or("").rsplit("::").next().unwrap_or("").to_owned();
        if from != to && leaf(arg) == leaf(param) {
            return false;
        }
        if from == to || self.rank(arg, arg_class, param, param_class).is_some() {
            return false;
        }
        let name_of = |id: NodeId| graph.get_node(id).ok().and_then(|n| n.properties.get_string("name")).map(plain_name).unwrap_or_default();
        let pointers = arg.ends_with('*') && param.ends_with('*');
        // the conversion operators of the argument's class and of its bases, all known
        let mut pending = vec![from];
        let mut seen = HashSet::new();
        while let Some(class) = pending.pop() {
            if !seen.insert(class) {
                continue;
            }
            // a class whose members or bases the graph does not fully know proves nothing
            if !pointers && !self.fully_known(graph, class) {
                return false;
            }
            let converts = self.functions.get(&class).into_iter().flatten().any(|f| {
                graph.get_node(*f).ok().and_then(|n| n.properties.get_string("name")).is_none_or(|n| {
                    n.rsplit("::").next().unwrap_or(n).strip_prefix("operator ").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_alphabetic()) && r != "new" && r != "delete")
                })
            });
            if converts && !pointers {
                return false;
            }
            pending.extend(self.extends.get(&class).cloned().unwrap_or_default());
        }
        if pointers {
            return true;
        }
        if !self.fully_known(graph, to) {
            return false;
        }
        // a constructor of the parameter's class taking one argument may convert
        let own = name_of(to);
        let own = own.rsplit("::").next().unwrap_or(&own).to_owned();
        !self.functions.get(&to).into_iter().flatten().any(|f| {
            let Ok(node) = graph.get_node(*f) else { return true };
            let name = node.properties.get_string("name").map(plain_name).unwrap_or_default();
            if name.rsplit("::").next() != Some(own.as_str()) {
                return false;
            }
            let params = parameter_types(&node.properties).unwrap_or_default();
            // the copy and move constructors, and one of no argument, never convert
            super::arity(&node.properties).is_none_or(|(total, required, variadic)| required <= 1 && (total >= 1 || variadic))
                && !(params.len() == 1 && params[0].rsplit("::").next() == Some(own.as_str()))
        })
    }

    /// A namespace-scope variable `written` seen from the site's scope outwards (one type, a file the site sees).
    pub(super) fn variable(&self, written: &str, ctx: &TypeContext) -> Option<(String, String)> {
        let global = written.starts_with("::");
        let written = written.trim_start_matches("::");
        for level in if global { vec![String::new()] } else { super::levels(ctx.start) } {
            let key = if level.is_empty() { written.to_owned() } else { format!("{level}::{written}") };
            let found: Vec<&(String, String)> =
                self.variables.get(&key).into_iter().flatten().filter(|(_, f)| ctx.visible.contains(f)).collect();
            let Some((first, _)) = found.first() else { continue };
            // (`extern a::T x;` in a header, `T x;` in the file: the longest way it is written)
            let t = found.iter().map(|(x, _)| normalized(x)).max_by_key(String::len).unwrap_or_else(|| normalized(first));
            if t.contains("auto") || !found.iter().all(|(x, _)| { let x = normalized(x); x == t || t.ends_with(&format!("::{x}")) }) {
                return None;
            }
            return Some((t, target_namespace(&key).to_owned()));
        }
        // a constant of a generated enumeration
        let from = if global { format!("::{written}") } else { written.to_owned() };
        if let Some(found) = self.generated_names(&from, ctx.start, Some(ctx)).iter().find_map(|name| self.proto.constant(name)) {
            return Some((format!("::{found}"), String::new()));
        }
        // `KING` of `enum PieceType { …, KING };`
        for level in if global { vec![String::new()] } else { super::levels(ctx.start) } {
            let key = if level.is_empty() { written.to_owned() } else { format!("{level}::{written}") };
            if let Some(found) = self.enumerators.get(&key) {
                let [one] = &found[..] else { return None };
                return self.enum_nodes.get(one)?.iter().any(|(_, f)| ctx.visible.contains(f)).then(|| (format!("::{one}"), String::new()));
            }
        }
        // `Color::red` of an enumeration of the repository
        let (outer, _) = from.rsplit_once("::")?;
        let name = self.generated(outer, ctx.start, Some(ctx)).filter(|n| self.enums.contains_key(n))?;
        Some((format!("::{name}"), String::new()))
    }

    /// A written type as compared with the types of parameters: its text, aliases expanded, and the repository class it names.
    fn compared(&self, mut written: String, mut scope: String, ctx: &TypeContext) -> (String, Option<NodeId>) {
        // a repository alias of a non-class type (`using Ssn = std::int64_t;`)
        for _ in 0..4 {
            let bare = written.trim_end_matches(['*', ' ']).trim().to_owned();
            if self.resolve_type_at(&bare, &scope, ctx).is_some() || written.ends_with('*') {
                break;
            }
            let Some((aliased, at)) = self.expand_alias(&bare, &scope, ctx) else {
                if let Some(library) = self.library_name(&bare, &scope, ctx) {
                    written = library;
                }
                break;
            };
            written = aliased;
            scope = at;
        }
        let shown = super::comparable(&written);
        let bare = written.trim_end_matches(['*', ' ']).trim();
        let class = self.resolve_type_at(bare, &scope, ctx).map(|(id, _)| id);
        let shown = if class.is_none() { self.generated_text(bare, &written, &scope, Some(ctx)).unwrap_or(shown) } else { shown };
        (shown, class)
    }

    /// The type with its template arguments written: `using Set = BitSet<Flag>;` for `Set`.
    fn instance(&self, t: &str, scope: &str, ctx: &TypeContext) -> (String, String) {
        let (mut object, mut at) = (t.trim_end_matches(['*', ' ']).to_owned(), scope.to_owned());
        for _ in 0..4 {
            if object.contains('<') {
                break;
            }
            let Some((aliased, from)) = self.alias_from(&object, &at, ctx).or_else(|| self.expand_alias(&object, &at, ctx)) else { break };
            (object, at) = (aliased.trim_end_matches(['*', ' ']).to_owned(), from);
        }
        (object, at)
    }

    /// what the object type `t` (`Box<Item>`) gives for each parameter of the class template.
    fn given(&self, graph: &CodeGraph, class: NodeId, t: &str, scope: &str, ctx: &TypeContext) -> Vec<super::Given> {
        let names = graph.get_node(class).ok().and_then(|n| n.properties.get_string_list_compat("cpp_template_types")).unwrap_or_default();
        let (object, scope) = self.instance(t, scope, ctx);
        match template_arguments(&object) {
            Some((_, given)) if given.len() == names.len() => names.into_iter().zip(given)
                .map(|(name, t)| (name, self.compared(normalized(&t), scope.clone(), ctx))).collect(),
            _ => Vec::new(),
        }
    }

    /// the argument types of a call for the overload choice: the crate's `argumentTypes`,
    /// an unknown one (`?`, `field:`) typed from its expression tree when it has one.
    pub(super) fn typed_arguments(&self, graph: &CodeGraph, types: &Value, exprs: &Value, ctx: &TypeContext) -> Option<Vec<Option<(String, Option<NodeId>)>>> {
        let given = self.argument_types(graph, ctx.class, ctx.start, &serde_json::json!({"argumentTypes": types}), ctx.visible);
        let Some(exprs) = exprs.as_array() else { return given };
        let mut out = given.unwrap_or_else(|| vec![None; exprs.len()]);
        if exprs.len() != out.len() {
            return Some(out);
        }
        for (slot, tree) in out.iter_mut().zip(exprs) {
            if slot.is_some() || !tree.is_object() {
                continue;
            }
            // (with the template arguments and the operators of the language)
            let Some((written, scope)) = self.expression_type(graph, tree, ctx, 0)
                .or_else(|| ctx.reader(self, graph).eval(tree, 0)
                    // (a part that is not known, or a number type whose name the absolute form does not keep)
                    .filter(|v| !super::instances::unsure(&v.t) && !(v.t.ends_with('*') && (v.t.contains("int64_t") || v.t.contains("unsigned"))))
                    .map(|v| (normalized(&v.t), String::new()))) else { continue };
            let (mut shown, class) = self.compared(written, scope, ctx);
            if tree["arr"] == true && shown.ends_with('*') {
                shown.truncate(shown.len() - 1);
                shown.push_str("[]");
            }
            *slot = Some((shown, class));
        }
        Some(out)
    }

    /// A member function of a standard library or Qt type the receiver expression reaches through (`front`, `back`,
    /// `at` of a container, `value` of an optional or expected, `get`/`data` of a smart pointer, `subspan` of a span):
    /// Some(the type) when the object is such a type, None otherwise.
    fn standard_member(&self, t: &str, scope: &str, arrow: bool, name: &str, ctx: &TypeContext) -> Option<Option<(String, String)>> {
        let (object, scope) = if arrow {
            if !t.ends_with('*') {
                return None;
            }
            self.pointee(t, scope, ctx, 0)?
        } else {
            (t.to_owned(), scope.to_owned())
        };
        // `using Diagnostics = std::vector<Diagnostic>;`
        let (object, scope) = self.unaliased(object, scope, ctx);
        let (base, args) = template_arguments(&object).map(|(base, args)| (standard_wrapper(base), args))?;
        if !(base.starts_with("std::") || base.starts_with('Q') || base.starts_with("absl::")) {
            return None;
        }
        let at = scope.to_owned();
        Some(match name {
            "front" | "back" | "at" if ELEMENTS.contains(&base) => args.first().map(|a| (normalized(a), at)),
            "value" if QT_MAPS.contains(&base) => args.get(1).map(|a| (normalized(a), at)),
            "at" if MAPS.contains(&base) => args.get(1).map(|a| (normalized(a), at)),
            "value" if base == "std::optional" => args.first().map(|a| (normalized(a), at)),
            "value" if base == "std::expected" => args.first().map(|a| (normalized(a), at)),
            "value_or" if base == "std::optional" || base == "std::expected" => args.first().map(|a| (normalized(a), at)),
            "error" if base == "std::expected" => args.get(1).map(|a| (normalized(a), at)),
            "lock" if base == "std::weak_ptr" => args.first().map(|a| (format!("std::shared_ptr<{}>", normalized(a)), at)),
            "get" if base == "std::weak_ptr" => None,
            n if ITERATING.contains(&n) && (ELEMENTS.contains(&base) || PAIR_MAPS.contains(&base) || QT_MAPS.contains(&base)) => {
                Some((format!("{ITERATOR}<{object}>"), at))
            }
            "key" | "value" if base == ITERATOR => {
                let (kind, of) = template_arguments(args.first()?)?;
                if !QT_MAPS.contains(&kind) {
                    return Some(None);
                }
                of.get(usize::from(name == "value")).map(|a| (normalized(a), at))
            }
            "front" | "back" if PAIR_MAPS.contains(&base) => None,
            "get" | "data" if SMART.contains(&base) => args.first().map(|a| (format!("{}*", normalized(a)), at)),
            "subspan" | "first" | "last" if base == "std::span" => Some((object.clone(), at)),
            "data" if matches!(base, "std::span" | "std::vector" | "std::array") => args.first().map(|a| (format!("{}*", normalized(a)), at)),
            "size" | "length" | "count" if base.starts_with("std::") && (ELEMENTS.contains(&base) || PAIR_MAPS.contains(&base)) => Some(("size_t".to_owned(), String::new())),
            _ => None,
        })
    }

    /// the type the `return` statements of `target` (a definition with an `auto` return
    /// type, or a declaration whose definitions all have one) give: one type.
    pub(super) fn auto_return(&self, target: NodeId) -> Option<(String, String)> {
        if let Some(found) = self.auto_returns.get(&target) {
            return Some(found.clone());
        }
        let found: Vec<&(String, String)> = self.definitions.get(&target)?.iter().map(|d| self.auto_returns.get(d)).collect::<Option<_>>()?;
        let first = found.first()?;
        found.iter().all(|f| super::comparable(&f.0) == super::comparable(&first.0)).then(|| (*first).clone())
    }

    /// The written return type of the member function `target` (not a template, not `auto`) with its class scope.
    fn returned(&self, graph: &CodeGraph, target: NodeId, name: &str) -> Option<(String, String)> {
        let p = &graph.get_node(target).ok()?.properties;
        let ret = normalized(&signature_return(p.get_string("signature")?, name)?);
        // (`template <typename K> Node operator[](const K&)` gives a `Node`)
        if p.get_string("cpp_template_signature").is_some() {
            let names = p.get_string_list_compat("cpp_template_types")?;
            if ret == "auto" || ret.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| names.iter().any(|n| n == w)) {
                return None;
            }
        }
        if ret == "auto" {
            return self.auto_return(target);
        }
        if ret.is_empty() || ret.contains("auto") || ret.contains("decltype") || ret == "void" {
            return None;
        }
        let qualified = plain_name(p.get_string("qualified_name").or_else(|| p.get_string("name"))?);
        Some((ret, target_namespace(&qualified).to_owned()))
    }

    /// The constructor of the repository class `class` that `n` arguments call, by their number, then by their types;
    /// Some(None) when the class declares none. None when it is not proven.
    fn constructor_of(&self, graph: &CodeGraph, class: NodeId, n: usize, site: &Value, ctx: &TypeContext) -> Option<Option<NodeId>> {
        let p = &graph.get_node(class).ok()?.properties;
        // `using Base::Base;`, macros or a template may bring constructors the graph does not list
        let proven = match p.get_string("cpp_member_lookup") {
            Some("proven" | "nested_class") => true,
            // what the lookup cannot follow in the body hides no constructor written there
            Some("class_scope_unproven") => false,
            _ => return None,
        };
        let own = plain_name(p.get_string("name")?);
        let leaf = own.rsplit("::").next()?.to_owned();
        let constructors: Vec<NodeId> = self.functions.get(&class).into_iter().flatten().copied().filter(|id| {
            graph.get_node(*id).ok().and_then(|f| f.properties.get_string("name").map(plain_name))
                .is_some_and(|f| f.rsplit("::").next() == Some(leaf.as_str()))
        }).collect();
        if constructors.is_empty() {
            // (`using Base::Base;` of a base outside the repository: the class is what is constructed)
            let inherited = p.get_string("cpp_member_lookup") == Some("class_scope_unproven") && p.get_int("cpp_base_count").unwrap_or(0) as usize > self.extends.get(&class).map_or(0, Vec::len)
                && p.get_string_list_compat("cpp_member_usings").unwrap_or_default().iter().any(|u| {
                    let mut parts = u.rsplit("::");
                    parts.next().is_some_and(|last| parts.next() == Some(last))
                });
            return (proven || inherited).then_some(None);
        }
        let mut accepting = Vec::new();
        for id in &constructors {
            let (total, required, variadic) = super::arity(&graph.get_node(*id).ok()?.properties)?;
            if required <= n && (n <= total || variadic) {
                accepting.push((*id, 0u8));
            }
        }
        // one argument of the class itself (or unknown) may copy or move it, whatever is declared
        let types = self.typed_arguments(graph, &site["argumentTypes"], &site["argumentExprs"], ctx);
        if n == 1 {
            match types.as_deref() {
                Some([Some((_, argument))]) if *argument != Some(class) => {}
                _ => return None,
            }
        }
        let one = match accepting[..] {
            [(one, _)] => one,
            [_, _, ..] => self.best_overload(graph, &accepting, types.as_deref().filter(|t| t.len() == n)?, &[]).ok()?,
            [] => return None,
        };
        match self.definitions.get(&one).map(Vec::as_slice) {
            Some([definition]) => Some(Some(*definition)),
            None | Some([]) if !self.unlinked.contains(&one) => Some(Some(one)),
            _ => None,
        }
    }

    /// the constructor a recorded construction calls: of the written type, or, for the
    /// initializer of a constructor, of the class itself (delegation), of the base or of the type of the member it names.
    pub(super) fn constructor(&self, graph: &CodeGraph, site: &Value, ctx: &TypeContext) -> Option<NodeId> {
        let written = site["callee"].as_str()?;
        let n = site["arguments"].as_u64()? as usize;
        let class = if site["initializer"] == true {
            let owner = ctx.class?;
            let p = &graph.get_node(owner).ok()?.properties;
            let own = plain_name(p.get_string("name")?);
            if own.rsplit("::").next() == Some(written) {
                owner
            } else if p.get_string_list_compat("cpp_member_names").is_some_and(|names| names.iter().any(|m| m == written)) {
                let (t, scope) = self.field_written(graph, owner, written)?;
                // a pointer or a reference is bound, not constructed
                let kinds = p.get_string_list_compat("cpp_field_types").unwrap_or_default();
                if t.ends_with('*') || kinds.iter().any(|k| k.split('|').next() == Some(written) && k.split('|').nth(1) != Some("val")) {
                    return None;
                }
                self.resolve_type_at(&t, &scope, ctx).filter(|(_, pointer)| !pointer)?.0
            } else {
                let (base, _) = self.resolve_type_at(written, ctx.start, ctx)?;
                self.extends.get(&owner).is_some_and(|bases| bases.contains(&base)).then_some(base)?
            }
        } else {
            self.resolve_type_at(written, ctx.start, ctx).filter(|(_, pointer)| !pointer)?.0
        };
        // `T x{…}` prefers a constructor taking `std::initializer_list`
        if site["braces"] == true && n > 0 && self.functions.get(&class).into_iter().flatten().any(|f| {
            graph.get_node(*f).ok().and_then(|f| f.properties.get_string("cpp_parameter_signature")).is_some_and(|s| s.contains("initializer_list"))
        }) {
            return None;
        }
        self.constructor_of(graph, class, n, site, ctx)?
    }

    /// what a call named after a type binds: the constructor of the repository class `written` names
    /// with that number of arguments (the class itself when it declares no constructor), the repository alias of a type
    /// from outside it (`using json = nlohmann::json;`), the static member function `C::f`. None when the caller's class
    /// may declare the name.
    /// the overloads of the member `name` of `class` that a call with an argument of dependent type may
    /// reach: the ones of that arity the other arguments do not exclude.
    pub(super) fn possible_members(&self, graph: &CodeGraph, class: NodeId, name: &str, site: &Value, ctx: &TypeContext) -> Vec<NodeId> {
        let Some(n) = site["arguments"].as_u64().map(|n| n as usize) else { return Vec::new() };
        let Ok(Some(declaring)) = self.declaring_in(graph, class, name, 0, false) else { return Vec::new() };
        let types = self.typed_arguments(graph, &site["argumentTypes"], &site["argumentExprs"], ctx).unwrap_or_default();
        let found = self.arity_candidates(graph, declaring, name, n).unwrap_or_default();
        let all: Vec<NodeId> = found.into_iter().filter(|id| {
            let Some(params) = graph.get_node(*id).ok().and_then(|n| parameter_types(&n.properties)) else { return true };
            let key = graph.get_node(*id).ok().and_then(|n| n.properties.get_string("qualified_name").map(plain_name)).unwrap_or_default();
            !types.iter().zip(&params).any(|(arg, param)| arg.as_ref().is_some_and(|(arg, class)| {
                let (param, to) = self.parameter(param, &key);
                self.incompatible(graph, arg, *class, &param, to)
            }))
        }).collect();
        // the definition of each, when it is written outside the class
        all.into_iter().map(|id| match self.definitions.get(&id).map(Vec::as_slice) {
            Some([definition]) => *definition,
            _ => id,
        }).collect()
    }

    /// `written` names a class of the repository from the scope of the call.
    pub(super) fn names_class(&self, written: &str, ctx: &TypeContext) -> bool {
        matches!(self.resolve_type_at(written, ctx.start, ctx), Some((_, false)))
    }

    pub(super) fn type_target(&self, graph: &CodeGraph, written: &str, global: bool, site: &Value, ctx: &TypeContext) -> Option<NodeId> {
        let first = written.split("::").next()?;
        if first.is_empty() || !written.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':')) {
            return None;
        }
        if let (Some(class), false) = (ctx.class, global) {
            let p = &graph.get_node(class).ok()?.properties;
            let own = plain_name(p.get_string("name")?);
            let injected = own.rsplit("::").next() == Some(first);
            if !injected && p.get_string_list_compat("cpp_member_names").unwrap_or_default().iter().any(|n| n == first) {
                // (a class nested in it, constructed by its name)
                let nested = self.classes.get(&format!("{own}::{written}")).filter(|_| first == written).and_then(|all| match all[..] { [(id, _)] => Some(id), _ => None })?;
                return self.constructor_of(graph, nested, site["arguments"].as_u64()? as usize, site, ctx)?;
            }
            // a base outside the repository, or not proven, may declare it
            if !injected && !matches!(self.declaring(graph, class, first, 0), Ok(None)) {
                return None;
            }
        }
        let n = site["arguments"].as_u64()? as usize;
        let name = if global { format!("::{written}") } else { written.to_owned() };
        if let Some((class, false)) = self.resolve_type_at(&name, ctx.start, ctx) {
            return match self.constructor_of(graph, class, n, site, ctx)? {
                Some(one) => Some(one),
                // no constructor declared: the class itself
                None => Some(class),
            };
        }
        // `Square(n)`, a conversion to an enumeration
        if n == 1 {
            let names: Vec<String> = super::levels(if global { "" } else { ctx.start }).into_iter().map(|l| if l.is_empty() { written.to_owned() } else { format!("{l}::{written}") })
                .chain(self.brought(written, ctx)).collect();
            if let Some(found) = names.iter().find_map(|name| self.enum_nodes.get(name)) {
                let seen: Vec<NodeId> = found.iter().filter(|(_, f)| ctx.visible.contains(f)).map(|(id, _)| *id).collect();
                return match seen[..] { [one] => Some(one), _ => None };
            }
        }
        // an alias of a type the repository does not define
        for level in if global { vec![String::new()] } else { super::levels(ctx.start) } {
            let key = if level.is_empty() { written.to_owned() } else { format!("{level}::{written}") };
            // (`C::f`, defined out of its class, is a member)
            let member = self.classes.contains_key(target_namespace(&key));
            if self.classes.contains_key(&key) || !member && self.free_functions.contains_key(&key) || self.variables.contains_key(&key) {
                return None;
            }
            let found: Vec<NodeId> = self.alias_nodes.get(&key).into_iter().flatten().filter(|(_, f)| ctx.visible.contains(f)).map(|(id, _)| *id).collect();
            if found.is_empty() {
                continue;
            }
            let [one] = found[..] else { return None };
            // an alias the graph follows to a repository class was decided above
            let (target, at) = self.expand_alias(&key, "", ctx)?;
            return self.resolve_type_at(target.trim_end_matches(['*', ' ']), &at, ctx).is_none().then_some(one);
        }
        let (class, leaf) = name.rsplit_once("::")?;
        let (class, pointer) = self.resolve_type_at(class, ctx.start, ctx)?;
        if pointer || graph.get_node(class).ok()?.properties.get_string("cpp_member_lookup") == Some("template_class") {
            return None;
        }
        // only a static member function is called through its class from outside (a base's member needs the object)
        let declaring = self.declaring_in(graph, class, leaf, 0, false).ok()??;
        let candidates = self.arity_candidates(graph, declaring, leaf, n)?;
        let is_static = |id: &NodeId| {
            graph.get_node(*id).ok().is_some_and(|f| {
                f.properties.get_bool("is_static") == Some(true)
                    || f.properties.get_string("signature").is_some_and(|s| s.split('(').next().unwrap_or("").split_whitespace().any(|w| w == "static"))
            })
        };
        if candidates.is_empty() || !candidates.iter().all(is_static) {
            return None;
        }
        let types = self.typed_arguments(graph, &site["argumentTypes"], &site["argumentExprs"], ctx);
        self.typed_target(graph, class, leaf, Some(n), types.as_deref(), false, ObjectCv::Unknown).ok()?
    }

    /// the member function a site with `receiverExpr` binds.
    pub(super) fn expression_target(&self, graph: &CodeGraph, site: &Value, ctx: &TypeContext) -> Result<Option<NodeId>, &'static str> {
        let (Some(tree), Some(arrow)) = (site.get("receiverExpr"), site["receiverExprArrow"].as_bool()) else { return Ok(None) };
        let Some(callee) = site["callee"].as_str() else { return Ok(None) };
        let callee: String = callee.split_whitespace().collect();
        // the member the crate names (also a member template `m<T>`)
        let Some(member) = site["receiverMember"].as_str().or_else(|| callee.rsplit(['.', '>']).next()) else { return Ok(None) };
        if member.is_empty() || !member.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Ok(None);
        }
        let Some((t, scope)) = self.expression_type(graph, tree, ctx, 0) else { return Ok(None) };
        self.receiver.set(None);
        let Some((class, template)) = self.object_class(graph, &t, &scope, arrow, ctx) else { return Ok(None) };
        self.receiver.set(Some(class));
        let arguments = site["arguments"].as_u64().map(|n| n as usize);
        let types = self.typed_arguments(graph, &site["argumentTypes"], &site["argumentExprs"], ctx);
        let cv = self.reached_cv(graph, tree, arrow, ctx, 0);
        let receiver = callee.strip_suffix(member).unwrap_or("").trim_end_matches(['.', '>', '-']);
        let lvalue = self.is_lvalue(graph, receiver, tree, arrow, ctx);
        self.refine_values(graph, &site["argumentExprs"], ctx);
        let given = if template { self.given(graph, class, &t, &scope, ctx) } else { Vec::new() };
        self.typed_target_of(graph, class, member, arguments, types.as_deref(), template, cv, lvalue, &given)
    }

    /// whether the object `receiver` (its text) designates is an lvalue: a name, a field, an element;
    /// the result of a call when it returns a reference.
    fn is_lvalue(&self, graph: &CodeGraph, receiver: &str, e: &Value, arrow: bool, ctx: &TypeContext) -> Option<bool> {
        if arrow {
            return Some(true);
        }
        if receiver.starts_with("std::move(") && receiver.ends_with(')') {
            return Some(false);
        }
        if !receiver.ends_with([')', '}']) {
            return (!receiver.is_empty()).then_some(true);
        }
        if e["k"] == "after" {
            return Some(false);
        }
        if e["k"] == "deref" {
            return Some(true);
        }
        let written = self.written_returns(graph, e, ctx, 0)?;
        let kind = |t: &String| t.trim_end().ends_with('&') && !t.trim_end().ends_with("&&");
        let first = kind(written.first()?);
        written.iter().all(|t| kind(t) == first).then_some(first)
    }
}

/// The parameter types (comparable) of a written function signature `… leaf(params) …`, the number of parameters
/// without a default argument, and whether it is variadic.
pub(super) fn written_parameters(signature: &str, leaf: &str, shown: &dyn Fn(&str) -> String) -> Option<(Vec<String>, usize, bool)> {
    // (a commented parameter name, `const std::string& /*code*/`, is no part of the type)
    let mut signature = signature.to_owned();
    while let Some(open) = signature.find("/*") {
        let close = signature[open..].find("*/").map_or(signature.len(), |c| open + c + 2);
        signature.replace_range(open..close, " ");
    }
    while let Some(open) = signature.find("[[") {
        let Some(close) = signature[open..].find("]]").map(|c| open + c + 2) else { break };
        signature.replace_range(open..close, " ");
    }
    let at = signature.find(&format!("{leaf}("))? + leaf.len() + 1;
    let (mut depth, mut current, mut parts) = (0i32, String::new(), Vec::new());
    for c in signature[at..].chars() {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            ')' if depth == 0 => break,
            ')' | '>' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    let mut params = Vec::new();
    let (mut required, mut variadic) = (0usize, false);
    for part in parts {
        let part = part.trim();
        if part == "void" && params.is_empty() {
            continue;
        }
        // (`format_string<T...> fmt` is one parameter)
        let outside: String = part.chars().scan(0i32, |depth, c| {
            *depth += i32::from(c == '<') - i32::from(c == '>');
            Some(if *depth > 0 || c == '>' { ' ' } else { c })
        }).collect();
        if outside.contains("...") && !part.contains('(') || part.ends_with("...") {
            variadic = true;
            continue;
        }
        let (declaration, default) = match part.split_once('=') {
            Some((d, _)) => (d.trim(), true),
            None => (part, false),
        };
        // drop the parameter's name (the last identifier after a type)
        let mut t = declaration.to_owned();
        let name_start = t.rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).map_or(0, |i| i + 1);
        if name_start > 0 && t[..name_start].trim_end().chars().last().is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '&' | '*' | '>')) {
            t.truncate(name_start);
        }
        params.push(shown(t.trim()));
        if !default {
            required += 1;
        }
    }
    Some((params, required, variadic))
}

/// the place of a built-in number type in the usual arithmetic conversions. The types whose size
/// depends on the platform are left out.
fn number_rank(written: &str) -> Option<usize> {
    let plain = written.trim().trim_end_matches('&').trim().trim_start_matches("const ").trim();
    ["bool", "char", "short", "int", "unsigned int", "long long", "float", "double"].iter().position(|t| *t == if plain == "unsigned" { "unsigned int" } else { plain })
}

fn arithmetic(a: &str, b: &str) -> Option<&'static str> {
    let rank = number_rank(a)?.max(number_rank(b)?);
    Some(["int", "int", "int", "int", "unsigned int", "long long", "float", "double"][rank])
}

const STANDARD_CONTAINERS: [&str; 14] = ["vector", "deque", "list", "array", "set", "multiset", "unordered_set", "map", "multimap", "unordered_map", "pair", "tuple", "queue", "stack"];

/// the types of other libraries that are the standard one of their name (`tl::expected`, `absl::StatusOr`).
fn standard_wrapper(base: &str) -> &str {
    match base {
        "tl::expected" | "nonstd::expected" | "folly::Expected" | "boost::expected" => "std::expected",
        "absl::StatusOr" | "absl::optional" | "boost::optional" | "tl::optional" | "nonstd::optional" | "folly::Optional" => "std::optional",
        _ => base,
    }
}

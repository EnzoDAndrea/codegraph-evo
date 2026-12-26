// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! original AST identities and conservative C# bindings.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::{CodeIR, FunctionEntity, ParserError};
use serde_json::json;
use std::{collections::HashSet, path::Path};
use tree_sitter::Node;

fn text(n: Node<'_>, s: &[u8]) -> String {
    n.utf8_text(s).unwrap_or_default().to_owned()
}
/// the arity shape of a parameter list: (total, required, trailing `params`).
/// The grammar inlines a `params` array into the list (a `params` token, a type and a name, no `parameter` node); a
/// default value (`= v`) or an `[Optional]` attribute makes a parameter optional.
fn arity_shape(list: Option<Node<'_>>, source: &[u8]) -> (usize, usize, bool) {
    let Some(list) = list else { return (0, 0, false) };
    let mut c = list.walk();
    let all: Vec<_> = list.children(&mut c).collect();
    let params_array = all.iter().any(|p| p.kind() == "params");
    let mut total = params_array as usize;
    let mut required = 0;
    for p in all.iter().filter(|p| p.kind() == "parameter") {
        total += 1;
        let mut c = p.walk();
        let parts: Vec<_> = p.children(&mut c).collect();
        let optional = parts.iter().any(|c| c.kind() == "=")
            || parts
                .iter()
                .filter(|c| c.kind() == "attribute_list")
                .flat_map(|l| children(*l))
                .filter(|a| a.kind() == "attribute")
                .any(|a| {
                    let name = a.child_by_field_name("name").map(|v| text(v, source)).unwrap_or_default();
                    matches!(name.rsplit(['.', ':']).next(), Some("Optional" | "OptionalAttribute"))
                });
        if !optional {
            required += 1;
        }
    }
    (total, required, params_array)
}
fn range(n: Node<'_>) -> (usize, usize) {
    (n.start_byte(), n.end_byte())
}
fn children(n: Node<'_>) -> Vec<Node<'_>> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}
fn is_type(n: Node<'_>) -> bool {
    matches!(
        n.kind(),
        "class_declaration"
            | "struct_declaration"
            | "record_declaration"
            | "enum_declaration"
            | "interface_declaration"
    )
}
fn named(n: Node<'_>) -> bool {
    matches!(
        n.kind(),
        "method_declaration"
            | "constructor_declaration"
            | "local_function_statement"
            | "destructor_declaration"
            | "operator_declaration"
            | "conversion_operator_declaration"
    )
}
fn ancestor<'a>(mut n: Node<'a>, pred: impl Fn(Node<'a>) -> bool) -> Option<Node<'a>> {
    while let Some(p) = n.parent() {
        if pred(p) {
            return Some(p);
        }
        n = p;
    }
    None
}
/// a member type without a modifier is private, unless an interface holds it.
fn is_private(n: Node<'_>, s: &[u8]) -> bool {
    let mods = modifiers(n, s);
    let open = ["public", "internal", "protected"].iter().any(|m| mods.contains(*m));
    ancestor(n, is_type).is_some_and(|t| !open && (mods.contains("private") || t.kind() != "interface_declaration"))
}
/// a property, an indexer or an event with code of its own (an accessor with a body, `=> …`, an
/// initializer): one caller, under its name.
fn has_code(n: Node<'_>) -> bool {
    matches!(n.kind(), "property_declaration" | "indexer_declaration" | "event_declaration")
        && (n.child_by_field_name("value").is_some()
            || children(n).into_iter().filter(|c| c.kind() == "accessor_list").flat_map(children).any(|a| a.child_by_field_name("body").is_some()))
}
/// The name of a function-like declaration: `Block`, `this[]`, `operator+`, `operator int`, `~C`.
fn declared_name(n: Node<'_>, s: &[u8]) -> Option<String> {
    let written = |field: &str| n.child_by_field_name(field).map(|v| text(v, s));
    match n.kind() {
        "indexer_declaration" => Some("this[]".to_owned()),
        "operator_declaration" => written("operator").map(|o| format!("operator{}", o.trim())),
        "conversion_operator_declaration" => written("type").map(|t| format!("operator {}", t.trim())),
        "destructor_declaration" => written("name").map(|c| format!("~{c}")),
        _ => written("name"),
    }
}
/// The children of a compilation unit. a file whole under `#if` keeps its namespace and its directives
/// inside the preprocessor node.
fn top_level(root: Node<'_>) -> Vec<Node<'_>> {
    let mut top = Vec::new();
    let mut pending: Vec<Node<'_>> = children(root).into_iter().rev().collect();
    while let Some(c) = pending.pop() {
        if c.kind().starts_with("preproc_if") {
            pending.extend(children(c).into_iter().rev());
        } else {
            top.push(c);
        }
    }
    top
}
fn qualified(n: Node<'_>, s: &[u8]) -> String {
    let mut parts = Vec::new();
    let mut current = Some(n);
    let mut root = n;
    while let Some(node) = current {
        root = node;
        if is_type(node) || node.kind() == "namespace_declaration" {
            if let Some(name) = node.child_by_field_name("name") {
                parts.push(text(name, s));
            }
        }
        current = node.parent();
    }
    parts.reverse();
    if let Some(ns) = top_level(root)
        .into_iter()
        .find(|c| c.kind() == "file_scoped_namespace_declaration")
    {
        if let Some(name) = ns.child_by_field_name("name") {
            parts.insert(0, text(name, s));
        }
    }
    parts.join(".")
}
fn modifiers(n: Node<'_>, s: &[u8]) -> HashSet<String> {
    children(n)
        .into_iter()
        .filter(|c| c.kind() == "modifier")
        .map(|c| text(c, s))
        .collect()
}
fn bindings(n: Node<'_>, s: &[u8], names: &mut HashSet<String>) {
    if matches!(
        n.kind(),
        "parameter"
            | "variable_declarator"
            | "property_declaration"
            | "event_declaration"
            | "catch_declaration"
            | "type_parameter"
            | "declaration_pattern"
    ) {
        if let Some(name) = n.child_by_field_name("name") {
            names.insert(text(name, s));
        }
    }
    if n.kind() == "foreach_statement" {
        if let Some(name) = n.child_by_field_name("left") {
            if name.kind() == "identifier" {
                names.insert(text(name, s));
            }
        }
    }
    if n.kind() == "lambda_expression" {
        if let Some(p) = n.child_by_field_name("parameters") {
            if p.kind() == "identifier" {
                names.insert(text(p, s));
            }
        }
    }
    for c in children(n) {
        bindings(c, s, names)
    }
}
/// names bound by deconstruction, `out var`, patterns and query clauses.
fn designations(n: Node<'_>, s: &[u8], names: &mut HashSet<String>) {
    match n.kind() {
        "declaration_expression" | "from_clause" | "let_clause" | "join_clause" | "join_into_clause" | "query_continuation" => {
            match n.child_by_field_name("name") {
                Some(name) => {
                    names.insert(text(name, s));
                }
                None => names.extend(children(n).into_iter().filter(|c| c.kind() == "identifier").map(|c| text(c, s))),
            }
        }
        "parenthesized_variable_designation" | "tuple_pattern" => {
            names.extend(children(n).into_iter().filter(|c| c.kind() == "identifier").map(|c| text(c, s)));
        }
        _ => {}
    }
    for c in children(n) {
        designations(c, s, names)
    }
}
fn identifier(v: &str) -> bool {
    let v = v.strip_prefix('@').unwrap_or(v);
    v.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && v.chars().all(|c| c.is_alphanumeric() || c == '_')
}
fn compact(v: &str) -> String {
    v.chars().filter(|c| !c.is_whitespace()).collect()
}
fn using_of(u: Node<'_>, s: &[u8]) -> serde_json::Value {
    let alias = u.child_by_field_name("name");
    let target = children(u)
        .into_iter()
        .filter(|c| Some(c.id()) != alias.map(|a| a.id()) && c.kind() != "comment")
        .last()
        .map(|c| compact(&text(c, s)))
        .unwrap_or_default();
    let mut cursor = u.walk();
    let static_ = u.children(&mut cursor).any(|c| c.kind() == "static");
    json!({
        "target": target.strip_prefix("global::").unwrap_or(&target),
        "alias": alias.map(|a| text(a, s)),
        "static": static_,
        "global": text(u, s).trim_start().starts_with("global"),
    })
}
fn using_list<'a>(list: impl Iterator<Item = Node<'a>>, s: &[u8]) -> Vec<serde_json::Value> {
    list.filter(|c| c.kind() == "using_directive").map(|u| using_of(u, s)).collect()
}
/// Levels of a namespace name (`A.B` -> `A`, `A.B`) after `levels`; the directives belong to the last one.
fn expand(name: Option<Node<'_>>, s: &[u8], own: Vec<serde_json::Value>, levels: &mut Vec<(String, Vec<serde_json::Value>)>) {
    let name = name.map(|n| compact(&text(n, s))).unwrap_or_default();
    let segments: Vec<&str> = name.split('.').filter(|p| !p.is_empty()).collect();
    for (k, segment) in segments.iter().enumerate() {
        let outer = levels.last().map(|l| l.0.clone()).unwrap_or_default();
        let ns = if outer.is_empty() { (*segment).to_owned() } else { format!("{outer}.{segment}") };
        levels.push((ns, if k + 1 == segments.len() { own.clone() } else { Vec::new() }));
    }
}
/// The namespace levels of a position, innermost first, each with its using directives; the compilation unit
/// (`""`, file usings) last.
fn scope_levels(n: Node<'_>, s: &[u8]) -> serde_json::Value {
    let mut decls = Vec::new();
    let mut root = n;
    let mut current = Some(n);
    while let Some(a) = current {
        if a.kind() == "namespace_declaration" && a.id() != n.id() {
            decls.push(a);
        }
        root = a;
        current = a.parent();
    }
    decls.reverse();
    let top = top_level(root);
    let file_scoped = top.iter().copied().find(|c| c.kind() == "file_scoped_namespace_declaration");
    let mut levels = vec![(
        String::new(),
        using_list(top.iter().copied().filter(|c| file_scoped.is_none_or(|f| c.start_byte() < f.start_byte())), s),
    )];
    if let Some(f) = file_scoped {
        let own = using_list(top.iter().copied().filter(|c| c.start_byte() > f.start_byte()), s);
        expand(f.child_by_field_name("name"), s, own, &mut levels);
    }
    for d in decls {
        let own = d.child_by_field_name("body").map(|b| using_list(children(b).into_iter(), s)).unwrap_or_default();
        expand(d.child_by_field_name("name"), s, own, &mut levels);
    }
    levels.reverse();
    serde_json::Value::Array(levels.into_iter().map(|(ns, usings)| json!({"ns": ns, "usings": usings})).collect())
}
/// Member names of a type (fields, properties, events, methods, nested types, enum members, type parameters),
/// also under `#if`; constructors are not members by name.
fn member_names(n: Node<'_>, s: &[u8]) -> Vec<String> {
    fn walk(n: Node<'_>, s: &[u8], out: &mut HashSet<String>) {
        for c in children(n) {
            match c.kind() {
                "field_declaration" | "event_field_declaration" => bindings(c, s, out),
                "property_declaration" | "event_declaration" | "method_declaration" | "delegate_declaration"
                | "enum_member_declaration" | "class_declaration" | "struct_declaration" | "record_declaration"
                | "enum_declaration" | "interface_declaration" => {
                    if let Some(name) = c.child_by_field_name("name") {
                        out.insert(text(name, s));
                    }
                }
                k if k.starts_with("preproc_") => walk(c, s, out),
                _ => {}
            }
        }
    }
    let mut out = HashSet::new();
    if let Some(list) = children(n).into_iter().find(|c| c.kind() == "type_parameter_list") {
        bindings(list, s, &mut out);
    }
    if let Some(body) = n.child_by_field_name("body") {
        walk(body, s, &mut out);
    }
    let mut out: Vec<String> = out.into_iter().collect();
    out.sort();
    out
}
/// a binding found for a receiver name: `Some((type node, declaration))` when its
/// declared type is written (or `var x = new T(…)`), `None` when bound without a usable type.
type Typed<'a> = Option<(Node<'a>, Node<'a>)>;

/// The type of a `variable_declarator` of `declaration`: the written type, or `T` of `var x = new T(…)`.
fn declarator_type<'a>(declaration: Node<'a>, declarator: Node<'a>) -> Typed<'a> {
    let ty = declaration.child_by_field_name("type")?;
    if ty.kind() != "implicit_type" {
        return Some((ty, declarator));
    }
    let name = declarator.child_by_field_name("name").map(|n| n.id());
    let init = children(declarator).into_iter().find(|c| Some(c.id()) != name && c.kind() != "bracketed_argument_list")?;
    (init.kind() == "object_creation_expression").then_some(())?;
    Some((init.child_by_field_name("type")?, declarator))
}

/// `name` among the declarators of a `variable_declaration` ending before `before`.
fn in_declaration<'a>(declaration: Node<'a>, name: &str, before: usize, s: &[u8]) -> Option<Typed<'a>> {
    children(declaration)
        .into_iter()
        .filter(|d| d.kind() == "variable_declarator" && d.end_byte() <= before)
        .find(|d| d.child_by_field_name("name").is_some_and(|n| text(n, s) == name))
        .map(|d| declarator_type(declaration, d))
}

/// `name` among the parameters of a parameter list (an untyped lambda parameter has no type).
fn in_parameters<'a>(list: Node<'a>, name: &str, s: &[u8]) -> Option<Typed<'a>> {
    if list.kind() == "implicit_parameter" {
        return (text(list, s) == name).then_some(None);
    }
    children(list)
        .into_iter()
        .filter(|p| p.kind() == "parameter")
        .find(|p| p.child_by_field_name("name").is_some_and(|n| text(n, s) == name))
        .map(|p| p.child_by_field_name("type").map(|t| (t, p)))
}

/// The nearest local or parameter `name` visible at `site`, up to the enclosing type: `None` when there is none.
fn local_binding<'a>(site: Node<'a>, name: &str, s: &[u8]) -> Option<Typed<'a>> {
    let before = site.start_byte();
    let mut child = site;
    let mut current = site.parent();
    while let Some(a) = current {
        if is_type(a) {
            return None;
        }
        let found = match a.kind() {
            "block" | "switch_section" | "compilation_unit" => children(a)
                .into_iter()
                .filter(|c| c.end_byte() <= before)
                .filter_map(|c| match c.kind() {
                    "local_declaration_statement" => Some(c),
                    "global_statement" => children(c).into_iter().find(|g| g.kind() == "local_declaration_statement"),
                    _ => None,
                })
                .flat_map(|st| children(st).into_iter().filter(|c| c.kind() == "variable_declaration"))
                .find_map(|d| in_declaration(d, name, before, s)),
            "for_statement" | "using_statement" | "fixed_statement" => children(a)
                .into_iter()
                .filter(|c| c.kind() == "variable_declaration" && c.id() != child.id())
                .find_map(|d| in_declaration(d, name, before, s)),
            "foreach_statement" if a.child_by_field_name("body").is_some_and(|b| b.id() == child.id()) => {
                match a.child_by_field_name("left") {
                    Some(l) if l.kind() == "identifier" && text(l, s) == name => Some(
                        a.child_by_field_name("type").filter(|t| t.kind() != "implicit_type").map(|t| (t, a)),
                    ),
                    Some(l) if l.kind() != "identifier" => {
                        let mut names = HashSet::new();
                        designations(l, s, &mut names);
                        bindings(l, s, &mut names);
                        names.contains(name).then_some(None)
                    }
                    _ => None,
                }
            }
            "catch_clause" => children(a)
                .into_iter()
                .find(|c| c.kind() == "catch_declaration" && c.child_by_field_name("name").is_some_and(|n| text(n, s) == name))
                .map(|c| c.child_by_field_name("type").map(|t| (t, c))),
            "lambda_expression" | "anonymous_method_expression" => a
                .child_by_field_name("parameters")
                .or_else(|| children(a).into_iter().find(|c| c.kind() == "parameter_list"))
                .and_then(|p| in_parameters(p, name, s)),
            _ if named(a) => a.child_by_field_name("parameters").and_then(|p| in_parameters(p, name, s)),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
        child = a;
        current = a.parent();
    }
    None
}

/// A member `name` declared by the type `t` (this part): `Some(typed)` for a field, property or event (or a
/// primary-constructor parameter), `Some(None)` for any other member or one under `#if`; `None` when absent.
fn member_binding<'a>(t: Node<'a>, name: &str, s: &[u8]) -> Option<Typed<'a>> {
    fn walk<'a>(body: Node<'a>, name: &str, s: &[u8], conditional: bool) -> Option<Typed<'a>> {
        for c in children(body) {
            let found = match c.kind() {
                "field_declaration" | "event_field_declaration" => children(c)
                    .into_iter()
                    .filter(|d| d.kind() == "variable_declaration")
                    .find_map(|d| in_declaration(d, name, usize::MAX, s)),
                "property_declaration" | "event_declaration" if c.child_by_field_name("name").is_some_and(|n| text(n, s) == name) => {
                    Some(c.child_by_field_name("type").map(|t| (t, c)))
                }
                k if k.starts_with("preproc_") => walk(c, name, s, true),
                _ => c.child_by_field_name("name").filter(|n| text(*n, s) == name).map(|_| None),
            };
            if let Some(found) = found {
                return Some(if conditional { None } else { found });
            }
        }
        None
    }
    if let Some(p) = children(t).into_iter().find(|c| c.kind() == "parameter_list") {
        if let Some(found) = in_parameters(p, name, s) {
            return Some(found);
        }
    }
    walk(t.child_by_field_name("body")?, name, s, false)
}

/// Names bound by patterns, `out` declarations, deconstruction and query clauses anywhere in `n`.
fn flow_names(n: Node<'_>, s: &[u8], out: &mut HashSet<String>) {
    if matches!(n.kind(), "declaration_pattern" | "recursive_pattern" | "var_pattern") {
        if let Some(name) = n.child_by_field_name("name") {
            out.insert(text(name, s));
        }
    }
    for c in children(n) {
        flow_names(c, s, out);
    }
}

/// the declared type of the receiver variable `name` (`this.name` with
/// `this_only`) at `site`, with the node it is declared by; None when it cannot be proven.
fn variable_type<'a>(site: Node<'a>, name: &str, this_only: bool, flow: &HashSet<String>, s: &[u8]) -> Option<(Node<'a>, Node<'a>)> {
    if !this_only {
        if flow.contains(name) {
            return None;
        }
        if let Some(found) = local_binding(site, name, s) {
            return found;
        }
    }
    let mut t = ancestor(site, is_type);
    while let Some(ty) = t {
        if let Some(found) = member_binding(ty, name, s) {
            return found;
        }
        if this_only || modifiers(ty, s).contains("partial") || children(ty).iter().any(|c| c.kind() == "base_list") {
            return None; // another part or a base may declare it
        }
        t = ancestor(ty, is_type);
    }
    None
}

pub(crate) struct TypeDecl {
    pub span: (usize, usize),
    pub name: String,
    pub interface: bool,
    pub parent: Option<(usize, usize)>,
    partial: bool,
    inherited: bool,
    /// a nested type its subclasses do not see
    private: bool,
    shadowed: HashSet<String>,
    bases: Vec<String>,
    // the scope evidence of the cross-file binder
    namespace: String,
    arity: usize,
    kind: &'static str,
    members: Vec<String>,
    scope: usize,
}
pub(crate) struct Declaration {
    pub span: (usize, usize),
    pub owner: Option<(usize, usize)>,
    pub kind: &'static str,
    pub synthetic: bool,
    name: String,
    arity: usize,
    simple: bool,
    /// parameters without a default value, trailing `params` array
    required: usize,
    params_array: bool,
    static_: bool,
    virtual_: bool,
    lexical: Option<(usize, usize)>,
    shadowed: HashSet<String>,
    /// every other name the declaration binds (deconstruction, `out var`, query variables)
    designated: HashSet<String>,
    /// a syntax error or a blanked `#if` group: never resolved
    conditional: bool,
    /// under `#if` (no error): resolved, its edges `conditional`
    guarded: bool,
    /// the innermost `#if` group around the declaration; as a target it binds only the
    /// calls inside that group (outside it another configuration may bind them elsewhere)
    guard: Option<(usize, usize)>,
    /// a generic method (type parameter list)
    generic: bool,
    /// the type of the `this` parameter of a static method (an extension method)
    extension: Option<String>,
}
pub(crate) struct Site {
    caller: Option<usize>,
    byte: usize,
    line: usize,
    /// the line the expression starts on (`line` is the one of the called name)
    first_line: usize,
    /// In an `#if` group of which the other branches were blanked.
    blanked: bool,
    /// the reading (from 1) of the branches left out that shows the call; 0: the main one
    branch: usize,
    column: usize,
    end_line: usize,
    end_column: usize,
    name: String,
    callee: String,
    receiver: Option<String>,
    arity: usize,
    simple: bool,
    kind: String,
    uncertain: bool,
    /// the call or its caller is under `#if`
    guarded: bool,
    /// type arguments written at the call (`M<T>(…)`), 0 without
    type_args: usize,
    /// `Type.M(…)` candidate of the cross-file binder: receiver, namespace scope, enclosing type
    static_receiver: Option<String>,
    scope: usize,
    type_start: Option<usize>,
    /// the receiver evidence of the cross-file receiver pass (`csharpReceiver`)
    receiver_evidence: Option<serde_json::Value>,
}
struct Field {
    span: (usize, usize),
    owner: (usize, usize),
    name: String,
    type_name: String,
    line: usize,
    end_line: usize,
}

/// a `delegate` declaration: a type of its own, searchable, never a resolution target.
struct Delegate {
    owner: Option<(usize, usize)>,
    name: String,
    qualified: String,
    visibility: String,
    signature: String,
    line: usize,
    end_line: usize,
    /// what names it in a type position
    span: (usize, usize),
    namespace: String,
    arity: usize,
    private: bool,
    scope: usize,
}

/// another reading of the source: its tree, its text, the branches only it shows.
pub(crate) type Other<'t> = (Node<'t>, &'t [u8], &'t [(usize, usize)]);

pub(crate) struct Evidence {
    pub declarations: Vec<Declaration>,
    pub types: Vec<TypeDecl>,
    sites: Vec<Site>,
    fields: Vec<Field>,
    delegates: Vec<Delegate>,
    /// the distinct namespace scopes (JSON), indexed by types and sites
    scopes: Vec<String>,
    /// the parsed text still has syntax errors
    partial: bool,
    /// (owner span, element, attribute as written); the owner is the type for the type,
    /// its fields, properties and events, the method/constructor for itself and its parameters
    annotations: Vec<((usize, usize), String, String)>,
}

impl Declaration {
    /// `n` arguments fit the parameters (every required one given, no more
    /// than declared unless a `params` array takes them; the array itself counts as one argument).
    fn accepts(&self, n: usize) -> bool {
        self.required <= n && (n <= self.arity || self.params_array)
    }
    /// Exactly `n` parameters, none optional, no `params` array.
    fn exact(&self, n: usize) -> bool {
        !self.params_array && self.required == self.arity && self.arity == n
    }
}

/// the only candidate accepting `n` arguments; among several, the only exact
/// one when every other is a `params` method (C# prefers the normal form to the expanded one).
fn select<'a, T>(candidates: Vec<(T, &'a Declaration)>, n: usize) -> Option<(T, &'a Declaration)> {
    let mut targets: Vec<_> = candidates.into_iter().filter(|(_, f)| f.accepts(n)).collect();
    // a `params` method with as many parameters as arguments may take them in its normal form (the
    // array or the span itself): the count alone does not decide
    if targets.iter().any(|(_, f)| f.params_array && f.arity == n) && targets.len() > 1 {
        return None;
    }
    if targets.len() > 1 && targets.iter().filter(|(_, f)| f.exact(n)).count() == 1 && targets.iter().all(|(_, f)| f.exact(n) || f.params_array) {
        targets.retain(|(_, f)| f.exact(n));
    }
    (targets.len() == 1).then(|| targets.pop().unwrap())
}
impl Evidence {
    /// `blanked`: byte ranges of the `#if` groups `preproc::prepare` removed from the text.
    /// `kept`: the groups whose content was kept without the directives: everything there is `guarded`.
    /// `others`: the readings of the branches left out: their calls are sites of the declarations of the main text.
    pub fn extract<'t>(root: Node<'t>, source: &'t [u8], ir: &mut CodeIR, blanked: &[(usize, usize)], kept: &[(usize, usize)], others: &[Other<'t>]) -> Self {
        let in_blanked = |byte: usize| blanked.iter().any(|(a, b)| *a <= byte && byte < *b);
        let in_kept = |byte: usize| kept.iter().copied().find(|(a, b)| *a <= byte && byte < *b);
        let mut nodes = Vec::new();
        fn collect<'a>(n: Node<'a>, out: &mut Vec<Node<'a>>) {
            out.push(n);
            for c in children(n) {
                collect(c, out)
            }
        }
        collect(root, &mut nodes);
        let mut scopes: Vec<String> = Vec::new();
        let mut scope_ids: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut scope_in = |n: Node<'_>, source: &[u8]| -> usize {
            let key = scope_levels(n, source).to_string();
            *scope_ids.entry(key.clone()).or_insert_with(|| {
                scopes.push(key);
                scopes.len() - 1
            })
        };
        // the scope of the compilation unit is always recorded: a file with nothing but `global using`
        // directives has neither types nor calls
        if root.kind() == "compilation_unit" {
            scope_in(root, source);
        }
        let mut types = Vec::new();
        let old_classes = std::mem::take(&mut ir.classes);
        let old_traits = std::mem::take(&mut ir.traits);
        for &n in nodes.iter().filter(|&&n| is_type(n)) {
            let name = qualified(n, source);
            let interface = n.kind() == "interface_declaration";
            let mut visitor = crate::visitor::CSharpVisitor::new(source);
            visitor.visit_node(n);
            if interface {
                if let Some(mut t) = old_traits
                    .iter()
                    .find(|t| {
                        t.line_start == n.start_position().row + 1
                            && t.line_end == n.end_position().row + 1
                            && t.name.rsplit('.').next() == name.rsplit('.').next()
                    })
                    .cloned()
                    .or_else(|| visitor.traits.into_iter().next())
                {
                    t.name = name.clone();
                    ir.traits.push(t);
                }
            } else if let Some(mut c) = old_classes
                .iter()
                .find(|c| {
                    c.line_start == n.start_position().row + 1
                        && c.line_end == n.end_position().row + 1
                        && c.name.rsplit('.').next() == name.rsplit('.').next()
                })
                .cloned()
                .or_else(|| visitor.classes.into_iter().next())
            {
                c.name = name.clone();
                c.methods.clear();
                ir.classes.push(c);
            }
            let bases = children(n)
                .into_iter()
                .find(|c| c.kind() == "base_list" && !c.has_error())
                .map(|b| children(b).into_iter().map(|c| text(c, source)).collect())
                .unwrap_or_default();
            let levels = scope_levels(n, source);
            let namespace = levels[0]["ns"].as_str().unwrap_or("").to_owned();
            let scope = scope_in(n, source);
            let kind = match n.kind() {
                "struct_declaration" => "struct",
                "interface_declaration" => "interface",
                "enum_declaration" => "enum",
                "record_declaration" => {
                    let mut cursor = n.walk();
                    let is_struct = n.children(&mut cursor).any(|c| c.kind() == "struct");
                    if is_struct { "record_struct" } else { "record" }
                }
                _ => "class",
            };
            let arity = children(n)
                .into_iter()
                .find(|c| c.kind() == "type_parameter_list")
                .map(|l| children(l).into_iter().filter(|p| p.kind() == "type_parameter").count())
                .unwrap_or(0);
            let mut shadowed = HashSet::new();
            if let Some(body) = n.child_by_field_name("body") {
                for c in children(body) {
                    if matches!(
                        c.kind(),
                        "field_declaration"
                            | "event_field_declaration"
                            | "property_declaration"
                            | "event_declaration"
                    ) {
                        bindings(c, source, &mut shadowed);
                    }
                }
            }
            types.push(TypeDecl {
                span: range(n),
                name,
                interface,
                parent: ancestor(n, is_type).map(range),
                partial: modifiers(n, source).contains("partial"),
                inherited: children(n).iter().any(|c| c.kind() == "base_list"),
                private: is_private(n, source),
                shadowed,
                bases,
                namespace,
                arity,
                kind,
                members: member_names(n, source),
                scope,
            });
        }
        ir.inheritance.clear();
        ir.implementations.clear();
        let mut old = std::mem::take(&mut ir.functions);
        let mut declarations = Vec::new();
        for &n in &nodes {
            let kind = if named(n) {
                n.kind()
            } else if matches!(
                n.kind(),
                "lambda_expression" | "anonymous_method_expression"
            ) {
                n.kind()
            } else if has_code(n) {
                "property"
            } else if n.kind() == "variable_declarator"
                && text(n, source).contains('=')
                && ancestor(n, |p| {
                    p.kind() == "field_declaration"
                        || p.kind() == "event_field_declaration"
                        || named(p)
                        || matches!(
                            p.kind(),
                            "lambda_expression" | "anonymous_method_expression"
                        )
                })
                .is_some_and(|p| {
                    p.kind() == "field_declaration" || p.kind() == "event_field_declaration"
                })
            {
                "field_initializer"
            } else if n.kind() == "global_statement"
                && !children(n)
                    .iter()
                    .any(|c| c.kind() == "local_function_statement")
            {
                "global"
            } else {
                continue;
            };
            // tree-sitter kind strings are static grammar identifiers.
            let kind = match kind {
                "method_declaration" => "method",
                "constructor_declaration" => "constructor",
                "local_function_statement" => "local_function",
                "destructor_declaration" => "destructor",
                "operator_declaration" => "operator",
                "conversion_operator_declaration" => "conversion",
                "lambda_expression" => "lambda",
                "anonymous_method_expression" => "anonymous_method",
                "field_initializer" => "field_initializer",
                "property" => "property",
                _ => "global",
            };
            let synthetic = !named(n);
            let owner = ancestor(n, is_type).map(range);
            let parent_name = owner
                .and_then(|r| types.iter().find(|t| t.span == r))
                .map(|t| t.name.clone());
            let raw_name = declared_name(n, source).unwrap_or_else(|| kind.to_owned());
            let name = if synthetic && kind != "property" {
                format!(
                    "<{kind}@{}:{}>",
                    n.start_position().row + 1,
                    n.start_position().column + 1
                )
            } else {
                raw_name
            };
            let params = n
                .child_by_field_name("parameters")
                .map(children)
                .unwrap_or_default();
            let params: Vec<_> = params
                .into_iter()
                .filter(|p| p.kind() == "parameter")
                .collect();
            let (arity, required, params_array) = arity_shape(n.child_by_field_name("parameters"), source);
            let simple = !params_array
                && !children(n)
                .iter()
                .any(|c| c.kind() == "type_parameter_list")
                && params.iter().all(|p| {
                    let v = text(*p, source);
                    !v.contains('=')
                        && !v
                            .split_whitespace()
                            .any(|w| matches!(w, "params" | "ref" | "out" | "in"))
                });
            let mods = modifiers(n, source);
            let old_index = old.iter().position(|f| {
                !synthetic
                    && f.name == name
                    && f.line_start == n.start_position().row + 1
                    && f.line_end == n.end_position().row + 1
                    && f.parent_class
                        .as_deref()
                        .map(|p| p.rsplit('.').next())
                        .flatten()
                        == parent_name
                            .as_deref()
                            .map(|p| p.rsplit('.').next())
                            .flatten()
                    // the visitor lists the `params` array too
                    && f.parameters.len() == arity
            });
            let mut f = old_index.map(|i| old.remove(i)).unwrap_or_else(|| {
                let mut f = FunctionEntity::new(
                    &name,
                    n.start_position().row + 1,
                    n.end_position().row + 1,
                );
                let stop = ["body", "accessors", "value"]
                    .iter()
                    .find_map(|f| n.child_by_field_name(f))
                    .map(|b| b.start_byte())
                    .unwrap_or(n.end_byte());
                f.signature = String::from_utf8_lossy(&source[n.start_byte()..stop])
                    .trim()
                    .trim_end_matches("=>")
                    .trim_end()
                    .to_owned();
                f.parameters = n
                    .child_by_field_name("parameters")
                    .map(|list| crate::visitor::parameters_of(list, source))
                    .unwrap_or_default();
                // `returns` of a method, `type` of a local function
                f.return_type = n
                    .child_by_field_name("returns")
                    .or_else(|| n.child_by_field_name("type"))
                    .map(|v| text(v, source))
                    .filter(|t| t != "void");
                f
            });
            f.name = name.clone();
            f.parent_class = parent_name;
            f.is_static = mods.contains("static");
            f.is_async = mods.contains("async");
            if kind == "property" {
                let interface = ancestor(n, is_type).is_some_and(|t| t.kind() == "interface_declaration");
                f.visibility = ["public", "protected", "internal", "private"].into_iter().find(|v| mods.contains(*v)).unwrap_or(if interface { "public" } else { "private" }).to_owned();
            }
            ir.functions.push(f);
            let mut shadowed = HashSet::new();
            let mut designated = HashSet::new();
            bindings(n, source, &mut shadowed);
            designations(n, source, &mut designated);
            let mut p = n.parent();
            while let Some(a) = p {
                if named(a) {
                    bindings(a, source, &mut shadowed);
                    designations(a, source, &mut designated);
                }
                p = a.parent();
            }
            // `static R M(this T x, …)`
            let extension = mods
                .contains("static")
                .then(|| params.first().copied())
                .flatten()
                .filter(|p| {
                    children(*p).iter().any(|c| matches!(c.kind(), "modifier" | "parameter_modifier" | "this") && text(*c, source) == "this")
                        || text(*p, source).split_whitespace().next() == Some("this")
                })
                .and_then(|p| p.child_by_field_name("type"))
                .map(|t| compact(&text(t, source)));
            declarations.push(Declaration {
                span: range(n),
                owner,
                kind,
                synthetic,
                name,
                arity,
                simple,
                required,
                params_array,
                static_: mods.contains("static"),
                virtual_: mods.iter().any(|m| {
                    matches!(
                        m.as_str(),
                        "virtual" | "override" | "abstract" | "extern" | "partial"
                    )
                }),
                lexical: ancestor(n, |p| p.kind() == "block" || p.kind() == "compilation_unit")
                    .map(range),
                shadowed,
                designated,
                // a declaration with a syntax error or in a blanked `#if` group is never
                // resolved; one only under `#if` is (`guarded`)
                conditional: ancestor(n, |p| p.is_error()).is_some() || n.has_error() || in_blanked(n.start_byte()),
                guarded: ancestor(n, |p| p.kind().starts_with("preproc_")).is_some() || in_kept(n.start_byte()).is_some(),
                guard: ancestor(n, |p| p.kind().starts_with("preproc_")).map(range).or_else(|| in_kept(n.start_byte())),
                generic: children(n).iter().any(|c| c.kind() == "type_parameter_list"),
                extension,
            });
        }
        let mut sites = Vec::new();
        let mut flow_cache: std::collections::HashMap<usize, HashSet<String>> = std::collections::HashMap::new();
        let calls = |n: &Node<'_>| {
            matches!(
                n.kind(),
                "invocation_expression"
                    | "object_creation_expression"
                    | "implicit_object_creation_expression"
                    | "constructor_initializer"
            )
        };
        let mut written: Vec<(Node<'t>, &'t [u8], usize)> = nodes.iter().copied().filter(calls).map(|n| (n, source, 0)).collect();
        for (k, (root, text, shown)) in others.iter().enumerate() {
            let mut all = Vec::new();
            collect(*root, &mut all);
            written.extend(all.into_iter().filter(calls).filter(|n| shown.iter().any(|(a, b)| *a <= n.start_byte() && n.end_byte() <= *b)).map(|n| (n, *text, k + 1)));
        }
        for (n, source, branch) in written {
            let mut scope_of = |n: Node<'_>| scope_in(n, source);
            let caller = declarations
                .iter()
                .enumerate()
                .filter(|(_, d)| d.span.0 <= n.start_byte() && n.end_byte() <= d.span.1)
                .min_by_key(|(_, d)| d.span.1 - d.span.0)
                .map(|(i, _)| i);
            let function = n.child_by_field_name("function");
            let mut simple = true;
            let mut receiver = None;
            // `M<T>(…)` / `C.M<T>(…)` name `M` with its written type arguments
            let mut type_args = 0usize;
            let generic_name = |g: Node<'_>, type_args: &mut usize| -> Option<String> {
                let id = children(g).into_iter().find(|c| c.kind() == "identifier")?;
                let list = children(g).into_iter().find(|c| c.kind() == "type_argument_list")?;
                *type_args = children(list).len().max(1);
                Some(text(id, source))
            };
            let name = if let Some(f) = function {
                match f.kind() {
                    "identifier" => text(f, source),
                    "generic_name" => generic_name(f, &mut type_args).unwrap_or_else(|| {
                        simple = false;
                        text(f, source)
                    }),
                    "member_access_expression" => {
                        receiver = f.child_by_field_name("expression").map(|o| text(o, source));
                        let name = f.child_by_field_name("name");
                        match name {
                            Some(m) if m.kind() == "identifier" => text(m, source),
                            Some(m) if m.kind() == "generic_name" => generic_name(m, &mut type_args).unwrap_or_else(|| {
                                simple = false;
                                text(m, source)
                            }),
                            other => {
                                simple = false;
                                other.map(|v| text(v, source)).unwrap_or_default()
                            }
                        }
                    }
                    _ => {
                        simple = false;
                        text(f, source)
                    }
                }
            } else {
                simple = false;
                n.child_by_field_name("type")
                    .map(|v| text(v, source))
                    .unwrap_or_default()
            };
            let args = n
                .child_by_field_name("arguments")
                .map(children)
                .unwrap_or_default();
            let args: Vec<_> = args
                .into_iter()
                .filter(|a| a.kind() == "argument")
                .collect();
            // a named argument counts as a plain one and `ref`/`out`/`in`
            // do not change the arity: neither blocks the binding
            let mut uncertain = function.is_some_and(|f| {
                children(f)
                    .iter()
                    .any(|c| c.kind() == "conditional_access_expression")
                    || f.kind() == "conditional_access_expression"
            });
            let mut guarded = caller.is_some_and(|i| declarations[i].guarded) || in_kept(n.start_byte()).is_some();
            let mut p = n.parent();
            while let Some(a) = p {
                if named(a) {
                    break;
                }
                // a call under `#if` is `guarded`, not uncertain
                if a.kind().starts_with("preproc_") {
                    guarded = true;
                }
                if matches!(a.kind(), "attribute" | "conditional_access_expression") {
                    uncertain = true;
                }
                if a.kind() == "invocation_expression"
                    && a.child_by_field_name("function")
                        .is_some_and(|f| text(f, source) == "nameof")
                {
                    uncertain = true;
                }
                if a.kind() == "assignment_expression"
                    && a.child_by_field_name("left")
                        .is_some_and(|l| l.kind() == "conditional_access_expression")
                {
                    uncertain = true;
                }
                p = a.parent();
            }
            if branch > 0 || ancestor(n, |p| p.is_error()).is_some() || n.has_error() || in_blanked(n.start_byte()) {
                uncertain = true;
            }
            let callee = function.map(|f| text(f, source)).unwrap_or_else(|| match n.kind() {
                // `: this(…)`, `: base(…)`
                "constructor_initializer" => {
                    let mut c = n.walk();
                    let base = n.children(&mut c).any(|k| k.kind() == "base");
                    if base { "base".to_owned() } else { "this".to_owned() }
                }
                _ => format!("new {name}").trim_end().to_owned(),
            });
            // `A.B.M(…)` whose receiver can only be a type (not a binding of the caller)
            let static_receiver = caller.and_then(|i| {
                let d = &declarations[i];
                let r = compact(receiver.as_deref()?);
                let path = r.strip_prefix("global::").unwrap_or(&r);
                let first = path.split('.').next().unwrap_or("");
                let eligible = n.kind() == "invocation_expression"
                    && simple
                    && !uncertain
                    && name != "nameof"
                    && !d.conditional
                    && !matches!(d.kind, "lambda" | "anonymous_method")
                    && path.split('.').all(identifier)
                    && (r.starts_with("global::")
                        || !(matches!(first, "this" | "base") || d.shadowed.contains(first) || d.designated.contains(first)));
                eligible.then_some(r)
            });
            // `M(…)`, `this.M(…)`, `base.M(…)`, `f.M(…)`, `this.f.M(…)` and, in a
            // lambda or anonymous method, `C.M(…)`
            let mut receiver_evidence = None;
            if let Some(d) = caller.map(|i| &declarations[i]) {
                let eligible = n.kind() == "invocation_expression"
                    && simple
                    && !uncertain
                    && name != "nameof"
                    && !d.conditional
                    && identifier(&name)
                    && ancestor(n, is_type).is_some();
                let top = {
                    let mut top = n;
                    let mut p = n.parent();
                    while let Some(a) = p {
                        if is_type(a) || a.kind() == "compilation_unit" {
                            break;
                        }
                        top = a;
                        p = a.parent();
                    }
                    top
                };
                let flow = flow_cache.entry(top.id()).or_insert_with(|| {
                    let mut names = HashSet::new();
                    flow_names(top, source, &mut names);
                    designations(top, source, &mut names);
                    names
                });
                let r = receiver.as_deref().map(compact);
                let lambda = matches!(d.kind, "lambda" | "anonymous_method");
                let mut decl: Option<(Node<'_>, Node<'_>)> = None;
                let form = match r.as_deref() {
                    _ if !eligible => None,
                    None => {
                        let local_function = declarations.iter().any(|f| {
                            f.kind == "local_function"
                                && f.name == name
                                && f.lexical.is_some_and(|(a, b)| a <= n.start_byte() && n.start_byte() < b)
                        });
                        let bound = d.shadowed.contains(&name)
                            || d.designated.contains(&name)
                            || flow.contains(&name)
                            || local_binding(n, &name, source).is_some();
                        (!local_function && !bound).then(|| json!({"form": "enclosing"}))
                    }
                    Some("this") => Some(json!({"form": "enclosing", "this": true})),
                    Some("base") => Some(json!({"form": "base"})),
                    Some(r) => {
                        let (this_only, var) = match r.strip_prefix("this.") {
                            Some(v) => (true, v),
                            None => (false, r),
                        };
                        if identifier(var) && (this_only || !r.contains('.')) {
                            decl = variable_type(n, var, this_only, flow, source);
                        }
                        let first = r.strip_prefix("global::").unwrap_or(r).split('.').next().unwrap_or("");
                        if decl.is_some() {
                            Some(json!({"form": "variable"}))
                        } else if lambda
                            && !this_only
                            && r.strip_prefix("global::").unwrap_or(r).split('.').all(identifier)
                            && !matches!(first, "this" | "base")
                            && (r.starts_with("global::")
                                || !(d.shadowed.contains(first)
                                    || d.designated.contains(first)
                                    || flow.contains(first)
                                    || local_binding(n, first, source).is_some()))
                        {
                            Some(json!({"form": "type", "receiver": r}))
                        } else {
                            None
                        }
                    }
                };
                if let Some(mut form) = form {
                    let mut keep = true;
                    if let Some((ty, at)) = decl {
                        let (ty, nullable) = match ty.kind() {
                            "nullable_type" => (ty.child_by_field_name("type").unwrap_or(ty), true),
                            _ => (ty, false),
                        };
                        let written = compact(&text(ty, source));
                        // a type parameter of an enclosing generic method or local function
                        let generic = {
                            let mut names = HashSet::new();
                            let mut p = Some(at);
                            while let Some(a) = p {
                                if named(a) || a.kind() == "delegate_declaration" {
                                    if let Some(list) = children(a).into_iter().find(|c| c.kind() == "type_parameter_list") {
                                        bindings(list, source, &mut names);
                                    }
                                }
                                p = a.parent();
                            }
                            names.contains(written.split(['.', '<']).next().unwrap_or(""))
                        };
                        keep = matches!(ty.kind(), "identifier" | "generic_name" | "qualified_name" | "alias_qualified_name")
                            && !generic;
                        form["type"] = json!(written);
                        form["nullable"] = json!(nullable);
                        form["declScope"] = json!(scope_of(at));
                        form["declTypeStart"] = json!(ancestor(at, is_type).map(|t| t.start_byte()));
                    }
                    if keep {
                        form["name"] = json!(name);
                        form["arity"] = json!(args.len());
                        form["typeArgs"] = json!(type_args);
                        form["scope"] = json!(scope_of(n));
                        form["typeStart"] = json!(ancestor(n, is_type).map(|t| t.start_byte()));
                        receiver_evidence = Some(form);
                    }
                }
            }
            sites.push(Site {
                receiver_evidence,
                caller,
                byte: n.start_byte(),
                // in a chain over several lines, the line of the called name
                line: function
                    .and_then(|f| match f.kind() {
                        "member_access_expression" => f.child_by_field_name("name"),
                        "conditional_access_expression" => children(f).into_iter().rfind(|c| c.kind() == "member_binding_expression"),
                        _ => None,
                    })
                    .unwrap_or(n)
                    .start_position()
                    .row
                    + 1,
                first_line: n.start_position().row + 1,
                blanked: branch > 0 || in_blanked(n.start_byte()),
                branch,
                column: n.start_position().column + 1,
                end_line: n.end_position().row + 1,
                end_column: n.end_position().column + 1,
                name,
                callee,
                receiver,
                arity: args.len(),
                simple,
                kind: n.kind().to_owned(),
                uncertain,
                guarded,
                type_args,
                scope: scope_of(n),
                type_start: ancestor(n, is_type).map(|t| t.start_byte()),
                static_receiver,
            });
        }
        let mut fields = Vec::new();
        for &n in nodes.iter().filter(|&&n| n.kind() == "variable_declarator") {
            if ancestor(n, |p| {
                matches!(p.kind(), "field_declaration" | "event_field_declaration")
                    || named(p)
                    || matches!(
                        p.kind(),
                        "lambda_expression" | "anonymous_method_expression"
                    )
            })
            .is_some_and(|p| matches!(p.kind(), "field_declaration" | "event_field_declaration"))
            {
                if let Some(owner) = ancestor(n, is_type) {
                    fields.push(Field {
                        span: range(n),
                        owner: range(owner),
                        name: n
                            .child_by_field_name("name")
                            .map(|n| text(n, source))
                            .unwrap_or_default(),
                        type_name: n
                            .parent()
                            .and_then(|p| p.child_by_field_name("type"))
                            .map(|t| text(t, source))
                            .unwrap_or_default(),
                        line: n.start_position().row + 1,
                        end_line: n.end_position().row + 1,
                    });
                }
            }
        }
        ir.calls.clear();
        // delegates (namespace, file or type members), kept apart from every resolution index
        let delegates = nodes
            .iter()
            .filter(|n| n.kind() == "delegate_declaration")
            .filter_map(|&n| {
                let name = text(n.child_by_field_name("name")?, source);
                // `qualified` of a delegate names its containers only (a delegate is not `is_type`)
                let containers = qualified(n, source);
                let owner = ancestor(n, is_type).map(range);
                let mods = modifiers(n, source);
                let visibility = ["public", "protected", "internal", "private"]
                    .into_iter()
                    .find(|v| mods.contains(*v))
                    .unwrap_or(if owner.is_some() { "private" } else { "internal" });
                Some(Delegate {
                    owner,
                    qualified: if containers.is_empty() { name.clone() } else { format!("{containers}.{name}") },
                    name,
                    visibility: visibility.to_owned(),
                    signature: text(n, source).lines().next().unwrap_or("").trim().to_owned(),
                    line: n.start_position().row + 1,
                    end_line: n.end_position().row + 1,
                    span: range(n),
                    namespace: scope_levels(n, source)[0]["ns"].as_str().unwrap_or("").to_owned(),
                    arity: children(n).into_iter().find(|c| c.kind() == "type_parameter_list").map_or(0, |l| children(l).into_iter().filter(|p| p.kind() == "type_parameter").count()),
                    private: is_private(n, source),
                    scope: scope_in(n, source),
                })
            })
            .collect();
        // every attribute list (not `[assembly:]`/`[module:]`)
        let mut annotations = Vec::new();
        for list in nodes.iter().filter(|n| n.kind() == "attribute_list") {
            let Some(target) = list.parent() else { continue };
            let specifier = children(*list)
                .into_iter()
                .find(|c| c.kind() == "attribute_target_specifier")
                .map(|c| text(c, source));
            if target.kind() == "compilation_unit" || specifier.as_deref().is_some_and(|s| s.starts_with("assembly") || s.starts_with("module")) {
                continue;
            }
            let name_of = |n: Node<'_>| n.child_by_field_name("name").map(|x| text(x, source)).unwrap_or_default();
            let owned: Vec<((usize, usize), String)> = if is_type(target) {
                vec![(range(target), "type".to_owned())]
            } else if named(target) {
                vec![(range(target), "method".to_owned())]
            } else if matches!(target.kind(), "field_declaration" | "event_field_declaration") {
                let Some(owner) = ancestor(target, is_type) else { continue };
                let mut names = Vec::new();
                fn declarators<'a>(n: Node<'a>, out: &mut Vec<Node<'a>>) {
                    for c in children(n) {
                        if c.kind() == "variable_declarator" { out.push(c) } else { declarators(c, out) }
                    }
                }
                declarators(target, &mut names);
                names.into_iter().map(|d| (range(owner), format!("field:{}", d.child_by_field_name("name").map(|x| text(x, source)).unwrap_or_else(|| text(d, source))))).collect()
            } else if matches!(target.kind(), "property_declaration" | "event_declaration" | "indexer_declaration") {
                let Some(owner) = ancestor(target, is_type) else { continue };
                vec![(range(owner), format!("field:{}", name_of(target)))]
            } else if target.kind() == "parameter" {
                let Some(owner) = ancestor(target, |a| named(a) || is_type(a)) else { continue };
                vec![(range(owner), format!("parameter:{}", name_of(target)))]
            } else {
                continue;
            };
            for attribute in children(*list).into_iter().filter(|c| c.kind() == "attribute") {
                for (span, element) in &owned {
                    annotations.push((*span, element.clone(), text(attribute, source)));
                }
            }
        }
        Self {
            declarations,
            types,
            sites,
            fields,
            delegates,
            scopes,
            partial: root.has_error(),
            annotations,
        }
    }

    /// an unqualified invocation `M(…)` from a method of a type that declares no method `M`:
    /// a candidate of the cross-file binder through the `using static` directives in force.
    fn using_static_candidate(&self, site: &Site) -> bool {
        let Some(d) = site.caller.map(|i| &self.declarations[i]) else { return false };
        let Some(owner) = d.owner else { return false };
        site.receiver.is_none()
            && site.simple
            && site.kind == "invocation_expression"
            && !matches!(d.kind, "lambda" | "anonymous_method")
            && !self.declarations.iter().any(|f| f.owner == Some(owner) && f.name == site.name)
    }

    fn resolve(&self, site: &Site) -> Result<usize, &'static str> {
        let Some(caller) = site.caller else {
            return Err("file_context_unproven");
        };
        let d = &self.declarations[caller];
        if site.uncertain || d.conditional || site.name == "nameof" {
            return Err("evaluation_or_configuration_unproven");
        }
        if matches!(d.kind, "lambda" | "anonymous_method") {
            return Err("deferred_execution");
        }
        if site.kind != "invocation_expression" || !site.simple {
            return Err("invocation_binding_unproven");
        }
        // `out var M`, `var (M, k)` hide a method `M` as any other binding does
        if d.shadowed.contains(&site.name) || site.receiver.is_none() && d.designated.contains(&site.name) {
            return Err("shadowed_binding");
        }
        let locals: Vec<_> = self
            .declarations
            .iter()
            .enumerate()
            .filter(|(_, f)| {
                f.kind == "local_function"
                    && f.name == site.name
                    && f.lexical
                        .is_some_and(|(a, b)| a <= site.byte && site.byte < b)
            })
            .collect();
        if site.receiver.is_none() && !locals.is_empty() {
            if locals.len() == 1
                && locals[0].1.accepts(site.arity)
                && !locals[0].1.conditional
                && locals[0].1.guard.is_none_or(|(a, b)| a <= site.byte && site.byte < b)
            {
                return Ok(locals[0].0);
            }
            return Err("local_overload_unproven");
        }
        let Some(owner) = d.owner else {
            return Err("type_context_unproven");
        };
        let Some(t) = self.types.iter().find(|t| t.span == owner) else {
            return Err("type_context_unproven");
        };
        if t.partial || t.inherited || t.interface {
            return Err("partial_or_inherited_binding_unproven");
        }
        if t.shadowed.contains(&site.name) {
            return Err("type_member_shadow");
        }
        if let Some(r) = site.receiver.as_deref() {
            if r != "this" && r != t.name && Some(r) != t.name.rsplit('.').next() {
                return Err("receiver_binding_unproven");
            }
            if r != "this" && d.shadowed.contains(r) {
                return Err("type_receiver_shadow");
            }
        }
        let family: Vec<_> = self
            .declarations
            .iter()
            .enumerate()
            .filter(|(_, f)| f.owner == Some(owner) && f.kind == "method" && f.name == site.name)
            .collect();
        let Some((id, target)) = select(family, site.arity) else {
            return Err("method_overload_unproven");
        };
        if target.virtual_ || target.conditional {
            return Err("dispatch_unproven");
        }
        // a target under `#if` binds only the calls of its group
        if target.guard.is_some_and(|(a, b)| !(a <= site.byte && site.byte < b)) {
            return Err("conditional_target");
        }
        // written type arguments name a generic method
        if site.type_args > 0 && !target.generic {
            return Err("method_overload_unproven");
        }
        if site.receiver.as_deref().is_some_and(|r| r != "this") && !target.static_ {
            return Err("static_binding_unproven");
        }
        if target.static_ && site.receiver.as_deref() == Some("this") {
            return Err("static_instance_receiver_unproven");
        }
        if !target.static_ && d.static_ {
            return Err("instance_binding_unproven");
        }
        Ok(id)
    }

    pub fn map(
        &self,
        ir: &CodeIR,
        g: &mut CodeGraph,
        path: &Path,
        file: NodeId,
        ids: &[NodeId],
        classes: &[NodeId],
        traits: &[NodeId],
    ) -> Result<(), ParserError> {
        let error = |e: codegraph::GraphError| ParserError::GraphError(e.to_string());
        let mut type_ids = Vec::new();
        let (mut ci, mut ti) = (0, 0);
        for t in &self.types {
            let id = if t.interface {
                let id = traits[ti];
                ti += 1;
                id
            } else {
                let id = classes[ci];
                ci += 1;
                id
            };
            type_ids.push(id);
            let mut p = g.get_node(id).map_err(error)?.properties.clone();
            p = p
                .with("language", "csharp")
                .with("declaration_start_byte", t.span.0 as i64)
                .with("declaration_end_byte", t.span.1 as i64)
                .with("source_base_types", t.bases.clone())
                .with("csharp_namespace", t.namespace.clone())
                .with("csharp_type_arity", t.arity as i64)
                .with("csharp_type_kind", t.kind)
                .with("csharp_partial", t.partial)
                .with("csharp_private", t.private)
                .with("csharp_members", t.members.clone())
                .with("csharp_scope", t.scope as i64);
            if let Some(outer) = t.parent {
                p = p.with("csharp_outer_start", outer.0 as i64);
            }
            g.update_node_properties(id, p).map_err(error)?;
        }
        // Rebuild containment by original type spans, including nested interfaces/types.
        let type_set: HashSet<_> = type_ids.iter().copied().collect();
        let function_set: HashSet<_> = ids.iter().copied().collect();
        let remove: Vec<_> = g
            .iter_edges()
            .filter(|(_, e)| {
                e.edge_type == EdgeType::Contains
                    && (type_set.contains(&e.target_id) || function_set.contains(&e.target_id))
            })
            .map(|(id, _)| id)
            .collect();
        for id in remove {
            g.delete_edge(id).map_err(error)?;
        }
        for (i, t) in self.types.iter().enumerate() {
            let owner = t
                .parent
                .and_then(|r| self.types.iter().position(|t| t.span == r))
                .map(|j| type_ids[j])
                .unwrap_or(file);
            g.add_edge(owner, type_ids[i], EdgeType::Contains, PropertyMap::new())
                .map_err(error)?;
        }
        for (i, t) in self.types.iter().enumerate() {
            let prefix = t.name.rsplit_once('.').map(|(p, _)| p).unwrap_or("");
            let mut unresolved_bases = Vec::new();
            for base in &t.bases {
                let qualified = if prefix.is_empty() {
                    base.clone()
                } else {
                    format!("{prefix}.{base}")
                };
                let targets: Vec<_> = self
                    .types
                    .iter()
                    .enumerate()
                    .filter(|(_, target)| target.name == *base || target.name == qualified)
                    .collect();
                if targets.len() == 1 && targets[0].0 != i && !t.partial && !targets[0].1.partial {
                    let (j, target) = targets[0];
                    let edge = if target.interface {
                        EdgeType::Implements
                    } else {
                        EdgeType::Extends
                    };
                    g.add_edge(
                        type_ids[i],
                        type_ids[j],
                        edge,
                        PropertyMap::new().with("resolved_by", "csharp_local_type_v1"),
                    )
                    .map_err(error)?;
                } else {
                    unresolved_bases.push(base.clone());
                }
            }
            if !unresolved_bases.is_empty() {
                let p = g
                    .get_node(type_ids[i])
                    .map_err(error)?
                    .properties
                    .clone()
                    .with("unresolved_base_types", unresolved_bases);
                g.update_node_properties(type_ids[i], p).map_err(error)?;
            }
        }
        for field in &self.fields {
            if let Some(t) = self.types.iter().position(|t| t.span == field.owner) {
                let props = PropertyMap::new()
                    .with("name", field.name.clone())
                    .with("path", path.display().to_string())
                    .with("owner_path", path.display().to_string())
                    .with("language", "csharp")
                    .with("type_annotation", field.type_name.clone())
                    .with("line_start", field.line as i64)
                    .with("line_end", field.end_line as i64)
                    .with("declaration_start_byte", field.span.0 as i64)
                    .with("declaration_end_byte", field.span.1 as i64)
                    .with("is_field", true)
                    .with("parent_class", self.types[t].name.clone());
                let id = g.add_node(NodeType::Variable, props).map_err(error)?;
                g.add_edge(type_ids[t], id, EdgeType::Contains, PropertyMap::new())
                    .map_err(error)?;
            }
        }
        for (i, d) in self.declarations.iter().enumerate() {
            let mut p = g.get_node(ids[i]).map_err(error)?.properties.clone();
            p = p
                .with("language", "csharp")
                .with("declaration_start_byte", d.span.0 as i64)
                .with("declaration_end_byte", d.span.1 as i64)
                .with("execution_scope_kind", d.kind)
                .with("is_synthetic", d.synthetic)
                .with("csharp_arity", d.arity as i64)
                .with("csharp_simple", d.simple)
                .with("csharp_virtual", d.virtual_)
                .with("csharp_conditional", d.conditional)
                .with("csharp_guarded", d.guarded)
                .with("csharp_generic", d.generic);
            if let Some(t) = &d.extension {
                p = p.with("csharp_extension_type", t.clone());
            }
            // the arity shape of the cross-file binders, only where it is not
            // the exact `csharp_arity` (an exact one: no property, as before)
            if !d.simple || d.required != d.arity {
                p = p.with("csharp_required_arity", d.required as i64);
            }
            if d.params_array {
                p = p.with("csharp_params_array", true);
            }
            g.update_node_properties(ids[i], p).map_err(error)?;
            let owner = d
                .owner
                .and_then(|r| self.types.iter().position(|t| t.span == r))
                .map(|j| type_ids[j])
                .unwrap_or(file);
            let enclosing = self
                .declarations
                .iter()
                .enumerate()
                .filter(|(j, p)| {
                    *j != i && p.span.0 <= d.span.0 && d.span.1 <= p.span.1 && p.span != d.span
                })
                .min_by_key(|(_, p)| p.span.1 - p.span.0)
                .map(|(j, _)| ids[j]);
            g.add_edge(
                enclosing.unwrap_or(owner),
                ids[i],
                EdgeType::Contains,
                PropertyMap::new(),
            )
            .map_err(error)?;
        }
        // `annotation_uses` on the owning type or method node
        let mut owners: std::collections::HashMap<(usize, usize), NodeId> = std::collections::HashMap::new();
        for (t, id) in self.types.iter().zip(&type_ids) {
            owners.insert(t.span, *id);
        }
        for (d, id) in self.declarations.iter().zip(ids) {
            owners.entry(d.span).or_insert(*id);
        }
        let mut uses = std::collections::HashMap::<NodeId, Vec<serde_json::Value>>::new();
        for (span, element, attribute) in &self.annotations {
            if let Some(id) = owners.get(span) {
                uses.entry(*id).or_default().push(serde_json::json!({"element": element, "annotation": attribute}));
            }
        }
        for (id, list) in uses {
            let p = g.get_node(id).map_err(error)?.properties.clone().with("annotation_uses", serde_json::Value::Array(list).to_string());
            g.update_node_properties(id, p).map_err(error)?;
        }
        // the namespace scopes of the file, and a partial parse declared
        let mut p = g.get_node(file).map_err(error)?.properties.clone();
        p = p.with("csharp_scopes", format!("[{}]", self.scopes.join(",")));
        if self.partial {
            p = p.with("parse_status", "partial");
        }
        g.update_node_properties(file, p).map_err(error)?;
        let mut unresolved = std::collections::HashMap::<NodeId, Vec<serde_json::Value>>::new();
        for site in &self.sites {
            let caller = site.caller.map(|i| ids[i]).unwrap_or(file);
            let id = format!(
                "{}:{}:{}:{}:{}",
                path.display(),
                site.first_line,
                site.column,
                site.end_line,
                site.end_column
            );
            match self.resolve(site){Ok(target)=>{let p=PropertyMap::new().with("resolver","csharp_local_v1").with("resolved_by","csharp_local_v1").with("resolver_evidence_version",1i64).with("resolution_status","resolved_static").with("is_direct",true).with("binding",site.callee.clone()).with("call_site_id",id).with("call_site_line",site.line as i64).with("call_site_column",site.column as i64).with("call_site_end_line",site.end_line as i64).with("call_site_end_column",site.end_column as i64);
                // a call, caller or target under `#if`
                let p=if site.guarded||self.declarations[target].guarded{p.with("conditional",true)}else{p};
                g.add_edge(caller,ids[target],EdgeType::Calls,p).map_err(error)?;},Err(reason)=>{
                // `line`/`column` as the other languages
                let mut row=json!({"callee":site.callee,"line":site.line,"column":site.column,"endLine":site.end_line,"endColumn":site.end_column,"startByte":site.byte,"callSiteId":id,"isDirect":false,"resolutionStatus":"unresolved","reason":reason});
                if reason=="method_overload_unproven"&&self.using_static_candidate(site){
                    row["csharpUsingStatic"]=json!({"name":site.name,"arity":site.arity,"scope":site.scope,"typeStart":site.type_start,"typeArgs":site.type_args});
                }
                if let Some(receiver)=&site.static_receiver{
                    row["csharpStatic"]=json!({"receiver":receiver,"name":site.name,"arity":site.arity,"scope":site.scope,"typeStart":site.type_start,"typeArgs":site.type_args});
                }
                if let Some(evidence)=&site.receiver_evidence{
                    row["csharpReceiver"]=evidence.clone();
                }
                if site.guarded||site.blanked{
                    row["guarded"]=json!(true);
                }
                if site.branch>0{
                    row["branch"]=json!(site.branch);
                }
                unresolved.entry(caller).or_default().push(row)}}
        }
        for (id, rows) in unresolved {
            let mut p = g.get_node(id).map_err(error)?.properties.clone();
            p = p
                .with(
                    "unresolved_call_sites",
                    serde_json::to_string(&rows).unwrap(),
                )
                .with("unresolved_count", rows.len() as i64)
                .with(
                    "unresolved_calls",
                    rows.iter()
                        .map(|r| r["callee"].as_str().unwrap().to_owned())
                        .collect::<Vec<_>>(),
                );
            g.update_node_properties(id, p).map_err(error)?;
        }
        // delegate types, added after every in-file resolution: no call, base type or import targets them.
        for d in &self.delegates {
            let props = PropertyMap::new()
                .with("name", d.name.clone())
                .with("qualified_name", d.qualified.clone())
                .with("path", path.display().to_string())
                .with("language", "csharp")
                .with("signature", d.signature.clone())
                .with("visibility", d.visibility.clone())
                .with("line_start", d.line as i64)
                .with("line_end", d.end_line as i64)
                .with("csharp_declaration_kind", "delegate")
                .with("declaration_start_byte", d.span.0 as i64)
                .with("declaration_end_byte", d.span.1 as i64)
                .with("csharp_namespace", d.namespace.clone())
                .with("csharp_type_arity", d.arity as i64)
                .with("csharp_private", d.private)
                .with("csharp_scope", d.scope as i64)
                .with("references_tracked", false);
            let props = match d.owner {
                Some(outer) => props.with("csharp_outer_start", outer.0 as i64),
                None => props,
            };
            let id = g.add_node(NodeType::Type, props).map_err(error)?;
            let owner = d
                .owner
                .and_then(|r| self.types.iter().position(|t| t.span == r))
                .map(|j| type_ids[j])
                .unwrap_or(file);
            g.add_edge(owner, id, EdgeType::Contains, PropertyMap::new())
                .map_err(error)?;
        }
        let _ = ir;
        Ok(())
    }
}

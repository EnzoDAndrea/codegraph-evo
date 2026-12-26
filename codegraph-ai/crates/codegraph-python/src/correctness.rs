// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// SPDX-License-Identifier: Apache-2.0
//! AST evidence and conservative, module-scoped resolution.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Binding {
    scope: String,
    name: String,
    module: String,
    symbol: String,
    expr: String,
    line: usize,
    parameter: bool,
    /// `expr` names the class (or function) of a value the name holds, not the value:
    /// the result of a call (`x = f(…)`, `with C(…) as x`), an annotated parameter or variable, an exception caught.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    instance: bool,
    /// a name bound to a value that is not read (loop and comprehension targets, unpacked and
    /// matched names, `*args`, `del`): whoever finds it knows only that outer names are hidden.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    opaque: bool,
    /// the function that writes the name after declaring it `global`/`nonlocal`; the name keeps its
    /// type only when every such value fits it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rebound: Option<String>,
    /// `x = None`, which never receives a call.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    null: bool,
    /// `with value as x`: `x` is what the value's `__enter__` gives.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    entered: bool,
    /// `x: T = …`, the declared type holds for every assignment.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    declared: bool,
}
#[derive(Clone, Serialize, Deserialize)]
struct CallSite {
    scope: String,
    callee: String,
    args: Vec<String>,
    // ordered map, deterministic `python_bindings` serialization.
    keywords: BTreeMap<String, String>,
    line: usize,
    #[serde(default)]
    column: Option<usize>,
    #[serde(default)]
    end_line: Option<usize>,
    #[serde(default)]
    end_column: Option<usize>,
    /// the line of the called name, when a chain over several lines starts above it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name_line: Option<usize>,
    /// the callee's receiver narrowed by an enclosing `isinstance(x, C)` positive branch.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    narrow: BTreeMap<String, Vec<String>>,
    /// the site is a bare decorator (`@name`, `@a.b`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    decorator: bool,
    /// the site is inside a lambda, a comprehension or a generator expression (outside the
    /// first iterable), whose body does not see a class scope.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    deferred: bool,
    /// `N` of a callee `N[…]` (a name or a path of attributes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generic: Option<String>,
    /// the callee starts with a name the lambda or the comprehension around the call binds.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    hidden: bool,
}
/// how a class statement is written.
#[derive(Clone, Default, Serialize, Deserialize)]
struct ClassHead {
    /// (base expression, written with a subscript); an expression of another form is an empty string.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    bases: Vec<(String, bool)>,
    /// keyword arguments (`metaclass=`, …) or `*`/`**` arguments.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    keywords: bool,
    /// PEP 695 type parameters (`class C[T]:`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    type_params: bool,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Evidence {
    bindings: Vec<Binding>,
    imports: usize,
    calls: Vec<CallSite>,
    /// (function scope, name, global) of each `global`/`nonlocal` declaration.
    #[serde(skip)]
    declared: Vec<(String, String, bool)>,
    /// the base class expressions of each class (qualified name in the file).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    classes: BTreeMap<String, Vec<String>>,
    /// the class statements of the file (qualified name in the file).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    heads: BTreeMap<String, ClassHead>,
    /// (scope, dotted module) of each `import a.b[.c]` without alias: the attribute
    /// path `a.b` of the bound name `a` is that submodule.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    submodules: Vec<(String, String)>,
    /// the `@staticmethod` functions, and those whose every `return` gives back their first parameter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    statics: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    fluent: Vec<String>,
}
impl Evidence {
    /// an assignment to a name declared `global` in its function re-assigns the module's
    /// variable (`nonlocal`: the nearest enclosing function's): where that scope binds it already, its binding gives
    /// the type (mypy's reading) and the function's is dropped; otherwise the binding moves to that scope.
    fn rebind_declared(&mut self) {
        let declared = std::mem::take(&mut self.declared);
        let bound_in = |bindings: &[Binding], scope: &str, name: &str| bindings.iter().any(|b| b.scope == scope && b.name == name);
        for (scope, name, global) in &declared {
            let target = if *global {
                Some(String::new())
            } else {
                let mut enclosing = scope.rsplit_once('.').map(|v| v.0.to_owned());
                while let Some(candidate) = enclosing.clone() {
                    let declared_there = declared.iter().any(|(s, n, _)| s == &candidate && n == name);
                    if !declared_there && self.bindings.iter().any(|b| b.scope == candidate && &b.name == name) {
                        break;
                    }
                    enclosing = candidate.rsplit_once('.').map(|v| v.0.to_owned());
                }
                enclosing
            };
            if let Some(target) = target {
                if bound_in(&self.bindings, &target, name) {
                    // kept to check that the module's type still holds
                    for b in self.bindings.iter_mut().filter(|b| &b.scope == scope && &b.name == name && !b.parameter) {
                        b.rebound = Some(std::mem::replace(&mut b.scope, target.clone()));
                    }
                } else {
                    for b in self.bindings.iter_mut().filter(|b| &b.scope == scope && &b.name == name && !b.parameter) {
                        b.scope = target.clone();
                    }
                }
            }
        }
    }
}
fn text(n: Node, src: &[u8]) -> String {
    n.utf8_text(src).unwrap_or("").to_string()
}
fn field(n: Node, key: &str, src: &[u8]) -> String {
    n.child_by_field_name(key)
        .map(|n| text(n, src))
        .unwrap_or_default()
}
fn binding(
    e: &mut Evidence,
    scope: &str,
    name: String,
    module: String,
    symbol: String,
    expr: String,
    line: usize,
) {
    if !name.is_empty() {
        e.bindings.push(Binding {
            scope: scope.into(),
            name,
            module,
            symbol,
            expr,
            line,
            parameter: false,
            instance: false,
            opaque: false,
            rebound: None,
            null: false,
            entered: false,
            declared: false,
        });
    }
}
/// every name a target or a pattern binds (`a, (b, *c)`, `case C(x=y)`), attributes as written.
fn target_names(n: Node, src: &[u8], out: &mut Vec<String>) {
    match n.kind() {
        "identifier" | "attribute" => out.push(text(n, src)),
        "subscript" | "call" => {}
        _ => {
            let mut c = n.walk();
            for child in n.named_children(&mut c) {
                target_names(child, src, out);
            }
        }
    }
}
/// The names a `case` pattern captures.
fn capture_names(n: Node, src: &[u8], out: &mut Vec<String>) {
    let mut c = n.walk();
    let children: Vec<_> = n.named_children(&mut c).collect();
    match n.kind() {
        "dotted_name" => {
            if children.len() == 1 && text(n, src) != "_" {
                out.push(text(n, src));
            }
        }
        "class_pattern" => children.iter().skip(1).for_each(|k| capture_names(*k, src, out)),
        "keyword_pattern" => children.iter().skip(1).for_each(|k| capture_names(*k, src, out)),
        "splat_pattern" => target_names(n, src, out),
        "as_pattern" => {
            for k in children {
                if k.kind() == "identifier" { out.push(text(k, src)) } else { capture_names(k, src, out) }
            }
        }
        _ => children.into_iter().for_each(|k| capture_names(k, src, out)),
    }
}
/// every `return` of a function gives back its first parameter (`return self`), never bound again.
fn returns_first_parameter(function: Node, src: &[u8]) -> bool {
    let Some(first) = function.child_by_field_name("parameters").and_then(|p| p.named_child(0)).filter(|p| p.kind() == "identifier") else { return false };
    let Some(body) = function.child_by_field_name("body") else { return false };
    let first = text(first, src);
    let mut stack = vec![body];
    let mut returned = false;
    while let Some(n) = stack.pop() {
        match n.kind() {
            "function_definition" | "class_definition" | "lambda" => continue,
            "yield" => return false,
            "return_statement" => {
                if n.named_child(0).is_none_or(|v| v.kind() != "identifier" || text(v, src) != first) {
                    return false;
                }
                returned = true;
            }
            _ => {}
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    returned && !binds_before(body, &first, usize::MAX, src)
}
fn bind_opaque(e: &mut Evidence, scope: &str, names: Vec<String>, line: usize) {
    for name in names {
        binding(e, scope, name, String::new(), String::new(), String::new(), line);
        if let Some(b) = e.bindings.last_mut() {
            b.opaque = true;
        }
    }
}
/// a name bound by a lambda or a comprehension that `n` stands in (the first iterable of a
/// comprehension is outside it), up to the nearest definition.
fn hidden_name(n: Node, name: &str, src: &[u8]) -> bool {
    let (mut grandchild, mut child, mut current) = (None, n, n.parent());
    while let Some(parent) = current {
        match parent.kind() {
            "function_definition" | "class_definition" => return false,
            "lambda" => {
                let mut names = Vec::new();
                if let Some(parameters) = parent.child_by_field_name("parameters").filter(|p| *p != child) {
                    let mut c = parameters.walk();
                    for p in parameters.named_children(&mut c) {
                        target_names(p.child_by_field_name("name").unwrap_or(p), src, &mut names);
                    }
                }
                if names.iter().any(|x| x == name) {
                    return true;
                }
            }
            "list_comprehension" | "set_comprehension" | "dictionary_comprehension" | "generator_expression" => {
                let mut cursor = parent.walk();
                let clauses: Vec<_> = parent.named_children(&mut cursor).filter(|c| c.kind() == "for_in_clause").collect();
                let outside = clauses.first().filter(|clause| **clause == child).is_some_and(|clause| {
                    clause.child_by_field_name("right").is_some_and(|r| grandchild.is_some_and(|g: Node| g.start_byte() >= r.start_byte()))
                });
                if !outside {
                    let mut names = Vec::new();
                    for clause in clauses {
                        if let Some(left) = clause.child_by_field_name("left") {
                            target_names(left, src, &mut names);
                        }
                    }
                    if names.iter().any(|x| x == name) {
                        return true;
                    }
                }
            }
            _ => {}
        }
        grandchild = Some(child);
        child = parent;
        current = parent.parent();
    }
    false
}
/// `body` binds `name` again before `before` (or anywhere when a loop inside it holds the place).
fn binds_before(body: Node, name: &str, before: usize, src: &[u8]) -> bool {
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        let looped = matches!(n.kind(), "for_statement" | "while_statement") && n.start_byte() <= before && before < n.end_byte();
        if n.start_byte() >= before && !looped {
            continue;
        }
        let mut names = Vec::new();
        match n.kind() {
            "assignment" | "augmented_assignment" | "for_statement" => {
                if let Some(left) = n.child_by_field_name("left") {
                    // the value is read before the name changes
                    if n.kind() == "for_statement" || n.end_byte() <= before {
                        target_names(left, src, &mut names);
                    }
                }
            }
            "named_expression" => names.extend(n.child_by_field_name("name").map(|k| text(k, src))),
            "as_pattern" | "as_pattern_target" => {
                if let Some(alias) = n.child_by_field_name("alias") {
                    target_names(alias, src, &mut names);
                }
            }
            "delete_statement" => target_names(n, src, &mut names),
            "function_definition" | "class_definition" => {
                names.extend(n.child_by_field_name("name").map(|k| text(k, src)));
                if names.iter().any(|x| x == name) {
                    return true;
                }
                continue;
            }
            "import_statement" | "import_from_statement" => {
                let mut c = n.walk();
                for k in n.named_children(&mut c) {
                    names.push(k.child_by_field_name("alias").map_or_else(|| text(k, src), |a| text(a, src)));
                }
            }
            _ => {}
        }
        if names.iter().any(|x| x == name) {
            return true;
        }
        if looped {
            // a later statement of the loop runs before the next round
            if n.child_by_field_name("body").is_some_and(|b| binds_before(b, name, usize::MAX, src)) {
                return true;
            }
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    false
}
/// a value that is the result of a call (`f(…)`, `a() or b()`).
fn called(n: Node) -> bool {
    match n.kind() {
        "call" => true,
        "boolean_operator" => {
            n.child_by_field_name("left").is_some_and(called) || n.child_by_field_name("right").is_some_and(called)
        }
        _ => false,
    }
}
fn mark_instance(e: &mut Evidence, instance: bool) {
    if let Some(b) = e.bindings.last_mut() {
        b.instance |= instance;
    }
}
/// the last binding holds `None`, or a value `value_expr` does not read.
fn mark_unread(e: &mut Evidence, value: Option<Node>) {
    if let Some(b) = e.bindings.last_mut() {
        b.null = value.is_some_and(|v| v.kind() == "none");
        b.opaque = !b.null && b.expr.is_empty();
    }
}
fn value_expr(n: Node, src: &[u8]) -> String {
    match n.kind() {
        "call" => field(n, "function", src),
        "identifier" | "attribute" => text(n, src),
        "boolean_operator" => {
            let left = n.child_by_field_name("left");
            let right = n.child_by_field_name("right");
            if field(n, "operator", src) == "or" {
                if let (Some(a), Some(b)) = (left, right) {
                    return format!("$or:{};{}", value_expr(a, src), value_expr(b, src));
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}
/// tree-sitter-python reads `[*g.c.values()]` as `((*g).c.values)()` (its
/// `primary_expression` admits the `*name` of assignment targets). In Python the star applies to the whole expression
/// that follows: a callee whose leftmost element is a `list_splat` belongs to the call of the expression after `*`.
/// Returns that expression's first node (the callee then runs from it to the end of the function node).
pub(crate) fn splat_start(function: Node) -> Option<Node> {
    let n = leftmost(function);
    (n.kind() == "list_splat").then(|| n.named_child(0)).flatten()
}
/// The leftmost element of a callee chain (object of attribute, function of call, value of subscript).
fn leftmost(function: Node) -> Node {
    let mut n = function;
    loop {
        let next = match n.kind() {
            "attribute" => n.child_by_field_name("object"),
            "call" => n.child_by_field_name("function"),
            "subscript" => n.child_by_field_name("value"),
            _ => None,
        };
        match next {
            Some(next) => n = next,
            None => return n,
        }
    }
}
/// tree-sitter-python reads `type(self)(x)[k] = v` as a type alias statement (PEP 695's
/// soft keyword) whose left side starts with `(self)`; `type` is a keyword only before a name. For the
/// parenthesized expression a mis-read statement starts with, the `type` keyword token (the call is `type(…)`).
pub(crate) fn type_keyword(parenthesized: Node) -> Option<Node> {
    if parenthesized.kind() != "parenthesized_expression" {
        return None;
    }
    let mut n = parenthesized;
    while let Some(parent) = n.parent() {
        if parent.kind() == "type_alias_statement" {
            let left = parent.child_by_field_name("left")?;
            let keyword = parent.child(0).filter(|k| k.kind() == "type")?;
            return (left.id() == n.id() && n.start_byte() == parenthesized.start_byte()).then_some(keyword);
        }
        if n.start_byte() != parenthesized.start_byte() {
            return None;
        }
        n = parent;
    }
    None
}
/// the classes an `isinstance(name, C)` / `isinstance(name, (C, D))` condition (or one side
/// of an `and`) narrows `name` to.
fn isinstance_classes(condition: Node, name: &str, src: &[u8]) -> Option<Vec<String>> {
    match condition.kind() {
        "parenthesized_expression" => isinstance_classes(condition.named_child(0)?, name, src),
        "boolean_operator" if field(condition, "operator", src) == "and" => condition
            .child_by_field_name("left")
            .and_then(|l| isinstance_classes(l, name, src))
            .or_else(|| condition.child_by_field_name("right").and_then(|r| isinstance_classes(r, name, src))),
        "call" if field(condition, "function", src) == "isinstance" => {
            let args = condition.child_by_field_name("arguments")?;
            let mut c = args.walk();
            let list: Vec<_> = args.named_children(&mut c).collect();
            if list.len() != 2 || list[0].kind() != "identifier" || text(list[0], src) != name {
                return None;
            }
            let classes: Vec<_> = match list[1].kind() {
                "identifier" | "attribute" => vec![text(list[1], src)],
                "tuple" | "parenthesized_expression" => {
                    let mut c = list[1].walk();
                    let items: Vec<_> = list[1].named_children(&mut c).collect();
                    if items.iter().all(|i| matches!(i.kind(), "identifier" | "attribute")) {
                        items.iter().map(|i| text(*i, src)).collect()
                    } else {
                        return None;
                    }
                }
                _ => return None,
            };
            (!classes.is_empty()).then_some(classes)
        }
        _ => None,
    }
}
/// the innermost `if`/`elif` whose positive branch holds `node` (also through functions
/// defined in it) and narrows `name`.
fn narrowing(node: Node, name: &str, src: &[u8]) -> Option<Vec<String>> {
    let mut child = node;
    while let Some(parent) = child.parent() {
        // a parameter of a function in between is another variable
        if matches!(parent.kind(), "function_definition" | "lambda") {
            let mut names = Vec::new();
            if let Some(parameters) = parent.child_by_field_name("parameters") {
                let mut c = parameters.walk();
                for p in parameters.named_children(&mut c) {
                    target_names(p.child_by_field_name("name").or_else(|| p.named_child(0)).unwrap_or(p), src, &mut names);
                }
            }
            if names.iter().any(|x| x == name) {
                return None;
            }
        }
        if matches!(parent.kind(), "if_statement" | "elif_clause")
            && parent.child_by_field_name("consequence").is_some_and(|c| c.id() == child.id())
        {
            if let Some(classes) = parent.child_by_field_name("condition").and_then(|c| isinstance_classes(c, name, src)) {
                // the name was bound again after the test
                if binds_before(child, name, node.start_byte(), src) {
                    return None;
                }
                return Some(classes);
            }
        }
        child = parent;
    }
    None
}
/// the name or attribute path of a decorator written without a call (`@name`, `@a.b`).
pub(crate) fn bare_decorator(decorator: Node) -> Option<Node> {
    if decorator.kind() != "decorator" {
        return None;
    }
    let mut cursor = decorator.walk();
    let expression = decorator.named_children(&mut cursor).find(|c| c.kind() != "comment")?;
    matches!(expression.kind(), "identifier" | "attribute").then_some(expression)
}
/// Where the call of a callee really starts and its text, when it is not the call node's own start: after the star of
/// a list element, at the `type` keyword of a mis-read type alias statement.
pub(crate) fn effective_callee<'a>(function: Node<'a>, src: &[u8]) -> Option<(String, tree_sitter::Point, Node<'a>)> {
    let first = leftmost(function);
    let start = if first.kind() == "list_splat" {
        first.named_child(0)?
    } else {
        type_keyword(first)?
    };
    Some((String::from_utf8_lossy(&src[start.start_byte()..function.end_byte()]).into_owned(), start.start_position(), start))
}
/// a name or a path of attributes over names (`N`, `m.N`).
fn dotted(n: Node) -> bool {
    match n.kind() {
        "identifier" => true,
        "attribute" => n.child_by_field_name("object").is_some_and(dotted),
        _ => false,
    }
}
/// whether `n` runs in a nested scope of its statement (lambda, comprehension or generator
/// expression body, the first iterable of a comprehension excepted), up to the nearest definition.
fn deferred_scope(n: Node) -> bool {
    let (mut grandchild, mut child, mut current) = (None, n, n.parent());
    while let Some(parent) = current {
        match parent.kind() {
            "function_definition" | "class_definition" => return false,
            "lambda" => return true,
            "list_comprehension" | "set_comprehension" | "dictionary_comprehension" | "generator_expression" => {
                let mut cursor = parent.walk();
                let first = parent.named_children(&mut cursor).find(|c| c.kind() == "for_in_clause");
                let iterable = first.filter(|clause| *clause == child).and_then(|clause| {
                    let mut cursor = clause.walk();
                    let keyword = clause.children(&mut cursor).find(|t| t.kind() == "in");
                    keyword.zip(grandchild).map(|(k, g): (Node, Node)| g.start_byte() >= k.end_byte())
                });
                if iterable != Some(true) {
                    return true;
                }
            }
            _ => {}
        }
        grandchild = Some(child);
        child = parent;
        current = parent.parent();
    }
    false
}
fn walk(n: Node, src: &[u8], scope: &str, e: &mut Evidence, function_scope: bool) {
    let line = n.start_position().row + 1;
    if matches!(n.kind(), "function_definition" | "class_definition") {
        let name = field(n, "name", src);
        let q = if scope.is_empty() {
            name
        } else {
            format!("{scope}.{name}")
        };
        if n.kind() == "class_definition" {
            // base classes as written (keywords such as metaclass= left out)
            let bases: Vec<String> = n
                .child_by_field_name("superclasses")
                .map(|list| {
                    let mut c = list.walk();
                    list.named_children(&mut c)
                        .filter(|b| matches!(b.kind(), "identifier" | "attribute"))
                        .map(|b| text(b, src))
                        .collect()
                })
                .unwrap_or_default();
            if !bases.is_empty() {
                e.classes.insert(q.clone(), bases);
            }
            // every base as written, keywords and PEP 695 parameters
            let mut head = ClassHead { type_params: n.child_by_field_name("type_parameters").is_some(), ..Default::default() };
            if let Some(list) = n.child_by_field_name("superclasses") {
                let mut c = list.walk();
                for base in list.named_children(&mut c).filter(|b| b.kind() != "comment") {
                    match base.kind() {
                        "identifier" | "attribute" if dotted(base) => head.bases.push((text(base, src), false)),
                        "subscript" if base.child_by_field_name("value").is_some_and(dotted) => {
                            head.bases.push((field(base, "value", src), true))
                        }
                        "keyword_argument" | "list_splat" | "dictionary_splat" => head.keywords = true,
                        _ => head.bases.push((String::new(), false)),
                    }
                }
            }
            e.heads.insert(q.clone(), head);
        }
        if n.kind() == "function_definition" {
            let decorated = n.parent().filter(|p| p.kind() == "decorated_definition");
            let is_static = decorated.is_some_and(|p| {
                let mut c = p.walk();
                let found = p.named_children(&mut c).filter(|d| d.kind() == "decorator").any(|d| text(d, src).trim_start_matches('@').trim() == "staticmethod");
                found
            });
            if is_static {
                e.statics.push(q.clone());
            }
            if returns_first_parameter(n, src) {
                e.fluent.push(q.clone());
            }
            if let Some(params) = n.child_by_field_name("parameters") {
                let mut c = params.walk();
                for param in params.named_children(&mut c) {
                    let annotation = field(param, "type", src);
                    let mut name = field(param, "name", src);
                    if name.is_empty() {
                        name = text(param, src)
                            .split(':')
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_string();
                    }
                    let annotated = !annotation.is_empty();
                    let spread = name.trim_start_matches('*').to_owned();
                    let spread = (spread != name && !spread.is_empty()).then_some(spread);
                    binding(e, &q, name, String::new(), String::new(), annotation, line);
                    if let Some(b) = e.bindings.last_mut() {
                        b.parameter = true;
                        b.instance = annotated;
                        b.declared = annotated;
                    }
                    // `*args` binds `args`, a tuple of unknown elements
                    bind_opaque(e, &q, spread.into_iter().collect(), line);
                }
            }
        }
        // defaults, decorators and base expressions are
        // outside the new body scope. Keep their physical sites in the outer
        // scope; never leak the declared body's calls into its parent.
        let body = n.child_by_field_name("body");
        let name = n.child_by_field_name("name");
        let mut cursor = n.walk();
        for child in n.named_children(&mut cursor) {
            if Some(child) != body && Some(child) != name {
                walk(child, src, scope, e, function_scope);
            }
        }
        if let Some(body) = body {
            walk(body, src, &q, e, n.kind() == "function_definition");
        }
        return;
    }
    match n.kind() {
        "call" => {
            let mut args = Vec::new();
            let mut keywords = BTreeMap::new();
            if let Some(arguments) = n.child_by_field_name("arguments") {
                let mut c = arguments.walk();
                for arg in arguments.named_children(&mut c) {
                    if arg.kind() == "keyword_argument" {
                        if let Some(value) = arg.child_by_field_name("value") {
                            keywords.insert(field(arg, "name", src), value_expr(value, src));
                        }
                    } else {
                        args.push(value_expr(arg, src));
                    }
                }
            }
            // an argument written with a name of the lambda or comprehension around it is not the
            // outer name
            let hides = |expr: &str| {
                let head: String = expr.trim_start_matches("$or:").chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                !head.is_empty() && hidden_name(n, &head, src)
            };
            args.iter_mut().chain(keywords.values_mut()).filter(|a| hides(a)).for_each(|a| a.clear());
            let function = n.child_by_field_name("function");
            let (callee, start) = match function.and_then(|f| effective_callee(f, src)) {
                Some((callee, start, _)) => (callee, start),
                None => (field(n, "function", src), n.start_position()),
            };
            let hidden = hides(&callee);
            let mut narrow = BTreeMap::new();
            if let Some((head, _)) = callee.split_once('.').filter(|_| !hidden) {
                if let Some(classes) = narrowing(n, head, src) {
                    narrow.insert(head.to_owned(), classes);
                }
            }
            e.calls.push(CallSite {
                scope: scope.into(),
                callee,
                args,
                keywords,
                line: start.row + 1,
                column: Some(start.column),
                end_line: Some(n.end_position().row + 1),
                end_column: Some(n.end_position().column),
                name_line: function.filter(|f| f.kind() == "attribute").and_then(|f| f.child_by_field_name("attribute"))
                    .map(|name| name.start_position().row + 1).filter(|line| *line != start.row + 1),
                narrow,
                decorator: false,
                deferred: deferred_scope(n),
                generic: function
                    .filter(|f| f.kind() == "subscript" && effective_callee(*f, src).is_none())
                    .and_then(|f| f.child_by_field_name("value"))
                    .filter(|v| dotted(*v))
                    .map(|v| text(v, src)),
                hidden,
            });
        }
        // a decorator without arguments (`@with_appcontext`, `@app.cli.command`) calls the named
        // object with the decorated definition: a site of the scope around the definition
        "decorator" if bare_decorator(n).is_some() => {
            let expression = bare_decorator(n).unwrap();
            e.calls.push(CallSite {
                scope: scope.into(),
                callee: text(expression, src),
                args: vec![String::new()],
                keywords: BTreeMap::new(),
                line: expression.start_position().row + 1,
                column: Some(expression.start_position().column),
                end_line: Some(expression.end_position().row + 1),
                end_column: Some(expression.end_position().column),
                name_line: None,
                narrow: BTreeMap::new(),
                decorator: true,
                deferred: deferred_scope(n),
                generic: None,
                hidden: false,
            });
        }
        "parenthesized_expression" if type_keyword(n).is_some() => {
            // `type(self)` starting a mis-read type alias statement
            let keyword = type_keyword(n).unwrap();
            let inner = n.named_child(0).map(|a| value_expr(a, src)).into_iter().collect();
            e.calls.push(CallSite {
                scope: scope.into(),
                callee: "type".into(),
                args: inner,
                keywords: BTreeMap::new(),
                line: keyword.start_position().row + 1,
                column: Some(keyword.start_position().column),
                end_line: Some(n.end_position().row + 1),
                end_column: Some(n.end_position().column),
                name_line: None,
                narrow: BTreeMap::new(),
                decorator: false,
                deferred: deferred_scope(n),
                generic: None,
                hidden: false,
            });
        }
        "global_statement" | "nonlocal_statement" if function_scope => {
            // the names a function declares global (nonlocal) belong to the module (an
            // enclosing function); the bindings are moved after the walk
            let mut c = n.walk();
            for name in n.named_children(&mut c).filter(|c| c.kind() == "identifier") {
                e.declared.push((scope.to_owned(), text(name, src), n.kind() == "global_statement"));
            }
        }
        // names bound to a value that is not read
        "for_statement" => {
            let mut names = Vec::new();
            if let Some(left) = n.child_by_field_name("left") {
                target_names(left, src, &mut names);
            }
            bind_opaque(e, scope, names, line);
        }
        "case_pattern" if n.parent().is_some_and(|p| p.kind() == "case_clause") => {
            let mut names = Vec::new();
            capture_names(n, src, &mut names);
            bind_opaque(e, scope, names, line);
            return;
        }
        "named_expression" => {
            let value = n.child_by_field_name("value");
            let expr = value.map(|v| value_expr(v, src)).unwrap_or_default();
            let before = e.bindings.len();
            binding(e, scope, field(n, "name", src), String::new(), String::new(), expr, line);
            if e.bindings.len() > before {
                mark_instance(e, value.is_some_and(called));
                mark_unread(e, value);
            }
        }
        "as_pattern" => {
            let mut c = n.walk();
            let children: Vec<_> = n.named_children(&mut c).collect();
            if children.len() == 2 && children[1].named_child(0).is_some_and(|t| t.kind() != "identifier") {
                // `with a as (b, c)`
                let mut names = Vec::new();
                target_names(children[1], src, &mut names);
                bind_opaque(e, scope, names, line);
            } else if children.len() == 2 {
                let before = e.bindings.len();
                binding(
                    e,
                    scope,
                    text(children[1], src),
                    String::new(),
                    String::new(),
                    value_expr(children[0], src),
                    line,
                );
                // `with C(…) as x`, `except E as e`: x and e are instances
                let caught = n.parent().is_some_and(|p| p.kind() == "except_clause");
                if e.bindings.len() > before {
                    mark_instance(e, called(children[0]) || caught);
                    mark_unread(e, Some(children[0]));
                    let with = n.parent().is_some_and(|p| p.kind() == "with_item");
                    if let Some(b) = e.bindings.last_mut() {
                        b.entered = with;
                    }
                }
            }
        }
        "import_statement" | "import_from_statement" | "future_import_statement" => {
            e.imports += 1;
            let module = if n.kind() == "future_import_statement" {
                "__future__".into()
            } else {
                field(n, "module_name", src)
            };
            let mut c = n.walk();
            for child in n.named_children(&mut c) {
                if Some(child) == n.child_by_field_name("module_name") {
                    continue;
                }
                // `from m import *` binds the name `*` to the module (looked up last, at module
                // scope, see `star_import`)
                if child.kind() == "wildcard_import" && n.kind() == "import_from_statement" {
                    binding(e, scope, "*".to_string(), module.clone(), String::new(), String::new(), line);
                    continue;
                }
                if !matches!(
                    child.kind(),
                    "dotted_name" | "identifier" | "aliased_import"
                ) {
                    continue;
                }
                let (original, alias) = if child.kind() == "aliased_import" {
                    (field(child, "name", src), field(child, "alias", src))
                } else {
                    (text(child, src), String::new())
                };
                if n.kind() == "import_statement" {
                    let bound = if alias.is_empty() {
                        original.split('.').next().unwrap_or("").to_string()
                    } else {
                        alias
                    };
                    let imported =
                        if original.contains('.') && bound == original.split('.').next().unwrap() {
                            e.submodules.push((scope.to_string(), original.clone()));
                            bound.clone()
                        } else {
                            original
                        };
                    binding(
                        e,
                        scope,
                        bound,
                        imported,
                        String::new(),
                        String::new(),
                        line,
                    );
                } else {
                    let bound = if alias.is_empty() {
                        original.clone()
                    } else {
                        alias
                    };
                    binding(
                        e,
                        scope,
                        bound,
                        module.clone(),
                        original,
                        String::new(),
                        line,
                    );
                }
            }
            return;
        }
        "assignment" | "augmented_assignment" => {
            let left = field(n, "left", src);
            let annotation = field(n, "type", src);
            let right = n.child_by_field_name("right");
            let instance = !annotation.is_empty() || right.is_some_and(called);
            let expr = if !annotation.is_empty() {
                annotation
            } else if let Some(right) = right {
                value_expr(right, src)
            } else {
                String::new()
            };
            let target = n.child_by_field_name("left");
            if target.is_some_and(|l| matches!(l.kind(), "pattern_list" | "tuple_pattern" | "list_pattern")) {
                // `a, b = C(), D()` binds each name to its value; any other value is not read
                let list = |n: Node| {
                    let mut c = n.walk();
                    let children: Vec<Node> = n.named_children(&mut c).filter(|k| k.kind() != "comment").collect();
                    children.into_iter().map(|k| (k.start_byte(), k.end_byte(), k.kind().to_owned())).collect::<Vec<_>>()
                };
                let targets = target.map(list).unwrap_or_default();
                let values = right.filter(|r| matches!(r.kind(), "expression_list" | "tuple")).map(list).unwrap_or_default();
                let paired = targets.len() == values.len() && !targets.iter().chain(&values).any(|(_, _, k)| k.contains("splat"));
                for (i, (from, to, _)) in targets.iter().enumerate() {
                    let Some(name) = target.and_then(|t| t.named_descendant_for_byte_range(*from, *to)) else { continue };
                    if paired && matches!(name.kind(), "identifier" | "attribute") {
                        let value = right.and_then(|r| r.named_descendant_for_byte_range(values[i].0, values[i].1));
                        binding(e, scope, text(name, src), String::new(), String::new(), value.map(|v| value_expr(v, src)).unwrap_or_default(), line);
                        mark_instance(e, value.is_some_and(called));
                        mark_unread(e, value);
                    } else {
                        let mut names = Vec::new();
                        target_names(name, src, &mut names);
                        bind_opaque(e, scope, names, line);
                    }
                }
            } else {
                let before = e.bindings.len();
                binding(e, scope, left, String::new(), String::new(), expr, line);
                if e.bindings.len() > before {
                    mark_instance(e, instance);
                    let declared = !field(n, "type", src).is_empty();
                    if let Some(b) = e.bindings.last_mut() {
                        b.declared = declared;
                    }
                    if !declared && right.is_some() {
                        mark_unread(e, right);
                    }
                }
            }
        }
        _ => {}
    }
    let mut c = n.walk();
    for child in n.named_children(&mut c) {
        // Keep annotation bindings for receiver inference, but never collect
        // calls from an assignment annotation in function scope. Resetting the
        // flag at class definitions preserves class/module policy and nested
        // function scopes. Match the IR extraction path.
        if function_scope
            && n.kind() == "assignment"
            && Some(child) == n.child_by_field_name("type")
        {
            continue;
        }
        walk(child, src, scope, e, function_scope);
    }
}
pub fn annotate(source: &str, file_id: NodeId, graph: &mut CodeGraph) -> Result<(), String> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .map_err(|e| e.to_string())?;
    let tree = parser.parse(source, None).ok_or("Python AST unavailable")?;
    let mut evidence = Evidence::default();
    walk(
        tree.root_node(),
        source.as_bytes(),
        "",
        &mut evidence,
        false,
    );
    evidence.rebind_declared();
    // the local names of the FastAPI constructors, true for an application (a root)
    let constructors = evidence
        .bindings
        .iter()
        .filter(|b| b.module == "fastapi" && ["APIRouter", "FastAPI"].contains(&b.symbol.as_str()))
        .map(|b| (b.name.clone(), b.symbol == "FastAPI"))
        .collect();
    crate::route_metadata::annotate(
        tree.root_node(),
        source.as_bytes(),
        file_id,
        graph,
        &constructors,
    );
    let node = graph.get_node(file_id).map_err(|e| e.to_string())?;
    let props = node
        .properties
        .clone()
        .with("import_statement_count", evidence.imports as i64)
        .with(
            "python_bindings",
            serde_json::to_string(&evidence).map_err(|e| e.to_string())?,
        );
    graph
        .update_node_properties(file_id, props)
        .map_err(|e| e.to_string())
}
#[derive(Clone)]
struct Symbol {
    id: NodeId,
    path: String,
    q: String,
    kind: NodeType,
    return_type: Option<String>,
    /// a looked-up name holding an instance of this class or the result of calling this
    /// function (not the definition itself)
    instance: bool,
    /// a parameter whose type was inferred from call sites (an instance or the class)
    uncertain: bool,
}
type LookupKey = (String, String, String, usize, usize);
type ParameterKey = (String, String, String, usize);
#[cfg_attr(test, derive(Clone))]
struct Resolver {
    symbols: Vec<Symbol>,
    files: HashMap<String, Evidence>,
    symbols_by_key: HashMap<(String, String), Vec<usize>>,
    aliases_by_leaf: HashMap<String, Vec<(String, usize)>>,
    calls_by_leaf: HashMap<String, Vec<(String, usize)>>,
    module_cache: std::cell::RefCell<HashMap<(String, String), Option<String>>>,
    lookup_cache: std::cell::RefCell<HashMap<LookupKey, Option<Symbol>>>,
    parameter_cache: std::cell::RefCell<HashMap<ParameterKey, Option<Symbol>>>,
    repository_names: std::cell::RefCell<HashSet<String>>,
    /// (path, last segment) of every symbol a file defines.
    defined_leaves: std::cell::RefCell<HashSet<(String, String)>>,
}
fn normalize(path: PathBuf) -> String {
    let mut out = PathBuf::new();
    for c in path.components() {
        if c == std::path::Component::ParentDir {
            out.pop();
        } else {
            out.push(c);
        }
    }
    out.to_string_lossy().to_string()
}
impl Resolver {
    fn cache_enabled(&self) -> bool {
        true
    }
    fn index_symbols(&mut self) {
        self.symbols_by_key.clear();
        for (index, symbol) in self.symbols.iter().enumerate() {
            self.symbols_by_key.entry((symbol.path.clone(), symbol.q.clone())).or_default().push(index);
        }
    }
    fn index_evidence(&mut self) {
        self.aliases_by_leaf.clear();
        self.calls_by_leaf.clear();
        for (path, evidence) in &self.files {
            for (index, binding) in evidence.bindings.iter().enumerate() {
                let mut keys = HashSet::new();
                keys.insert(binding.symbol.as_str());
                keys.insert(binding.expr.rsplit('.').next().unwrap_or(""));
                for key in keys {
                    self.aliases_by_leaf.entry(key.to_owned()).or_default().push((path.clone(), index));
                }
            }
            for (index, call) in evidence.calls.iter().enumerate() {
                let leaf = call.callee.rsplit('.').next().unwrap_or("");
                self.calls_by_leaf.entry(leaf.to_owned()).or_default().push((path.clone(), index));
            }
        }
    }
    fn alias_candidates(&self, leaf: &str) -> Vec<(&str, &Binding)> {
        self.aliases_by_leaf.get(leaf).into_iter().flatten()
            .map(|(path, index)| (path.as_str(), &self.files[path].bindings[*index])).collect()
    }
    fn caller_candidates(&self, leaf: &str) -> Vec<(&str, &CallSite)> {
        self.calls_by_leaf.get(leaf).into_iter().flatten()
            .map(|(path, index)| (path.as_str(), &self.files[path].calls[*index])).collect()
    }
    /// `a.b.X` with `a` bound by `import a.b` (same scope) is `X` of the submodule `a.b`,
    /// the longest imported prefix first, when the package `a` does not itself bind the name `b`.
    fn through_submodule(&self, path: &str, evidence: &Evidence, scope: &str, module: &str, package: &str, tail: &str) -> Option<Symbol> {
        let segments: Vec<&str> = tail.split('.').collect();
        for cut in (1..segments.len()).rev() {
            let dotted = format!("{module}.{}", segments[..cut].join("."));
            if !evidence.submodules.iter().any(|(s, m)| s == scope && *m == dotted) {
                continue;
            }
            let binds = self.files.get(package).is_some_and(|f| f.bindings.iter().any(|b| b.scope.is_empty() && b.name == segments[0]));
            if binds || self.symbol(package, segments[0]).is_some() {
                return None;
            }
            let target = self.module(path, &dotted)?;
            return self.symbol(&target, &segments[cut..].join("."));
        }
        None
    }

    fn module(&self, path: &str, module: &str) -> Option<String> {
        if !self.cache_enabled() { return self.module_uncached(path, module); }
        let key = (path.to_owned(), module.to_owned());
        if let Some(value) = self.module_cache.borrow().get(&key).cloned() { return value; }
        let result = self.module_uncached(path, module);
        self.module_cache.borrow_mut().insert(key, result.clone());
        result
    }
    fn module_uncached(&self, path: &str, module: &str) -> Option<String> {
        let dots = module.chars().take_while(|c| *c == '.').count();
        let suffix = module[dots..].replace('.', "/");
        let candidates: Vec<_> = if dots > 0 {
            let mut base = Path::new(path).parent()?.to_path_buf();
            for _ in 1..dots {
                base.pop();
            }
            vec![
                normalize(base.join(format!("{suffix}.py"))),
                normalize(base.join(&suffix).join("__init__.py")),
            ]
        } else {
            // `a.b` is `…/a/b.py` only where the directory holding `a` is not a regular
            // package (inside one the module's name starts with that package's)
            self.files
                .keys()
                .filter(|p| {
                    [format!("/{suffix}.py"), format!("/{suffix}/__init__.py")].iter().any(|tail| {
                        p.strip_suffix(tail.as_str())
                            .is_some_and(|root| !self.files.contains_key(&format!("{root}/__init__.py")))
                    })
                })
                .cloned()
                .collect()
        };
        let found: Vec<_> = candidates
            .into_iter()
            .filter(|p| self.files.contains_key(p))
            .collect();
        // the only file of that name is not the module unless the import can find it
        if let ([file], 0) = (&found[..], dots) {
            let top = suffix.split('/').next().unwrap_or("");
            let root = [format!("/{suffix}.py"), format!("/{suffix}/__init__.py")].iter().find_map(|t| file.strip_suffix(t.as_str()).map(str::to_owned));
            if !root.is_some_and(|root| crate::module_path::visible(path, &root, top, &|p| self.files.contains_key(p))) {
                return None;
            }
        }
        if found.len() == 1 {
            Some(found[0].clone())
        } else {
            None
        }
    }
    fn symbol(&self, path: &str, q: &str) -> Option<Symbol> {
        let found = self.symbols_by_key.get(&(path.to_owned(), q.to_owned()))?;
        (found.len() == 1).then(|| self.symbols[found[0]].clone())
    }
    fn as_type(&self, mut symbol: Symbol) -> Option<Symbol> {
        if symbol.kind == NodeType::Function && symbol.q.ends_with(".from_environment") {
            let class = symbol.q.rsplit_once('.')?.0;
            let declared = symbol
                .return_type
                .as_deref()?
                .trim()
                .trim_matches(|c| c == '\'' || c == '"');
            if declared != "Self" && declared != class && declared != class.rsplit('.').next()? {
                return None;
            }
            symbol = self.symbol(&symbol.path, class)?;
        }
        if symbol.kind == NodeType::Class {
            Some(symbol)
        } else {
            None
        }
    }
    fn parameter_type(&self, path: &str, scope: &str, name: &str, depth: usize) -> Option<Symbol> {
        if depth > 12 { return None; }
        if !self.cache_enabled() { return self.parameter_type_uncached(path, scope, name, depth); }
        let key = (path.to_owned(), scope.to_owned(), name.to_owned(), depth);
        if let Some(value) = self.parameter_cache.borrow().get(&key).cloned() { return value; }
        let result = self.parameter_type_uncached(path, scope, name, depth);
        self.parameter_cache.borrow_mut().insert(key, result.clone());
        result
    }
    fn parameter_type_uncached(&self, path: &str, scope: &str, name: &str, depth: usize) -> Option<Symbol> {
        if depth > 12 {
            return None;
        }
        let function = self.symbol(path, scope)?;
        let evidence = self.files.get(path)?;
        let params: Vec<_> = evidence
            .bindings
            .iter()
            .filter(|b| b.scope == scope && b.parameter)
            .collect();
        // Unannotated bound-method arguments have implicit self/cls and may be
        // invoked unbound. Do not infer from positional arguments without proof.
        if params
            .first()
            .map(|p| matches!(p.name.as_str(), "self" | "cls"))
            .unwrap_or(false)
        {
            return None;
        }
        let index = params.iter().position(|p| p.name == name)?;
        let mut types = HashSet::new();
        let mut inferred = None;
        let leaf = scope.rsplit('.').next()?;
        // A function alias can hide additional callers from the name-filtered
        // call-site scan. Keep parameter dispatch unresolved in that case.
        for (alias_path, binding) in self.alias_candidates(leaf) {
                let imports_alias = binding.name != leaf
                    && binding.symbol == leaf
                    && self
                        .module(alias_path, &binding.module)
                        .and_then(|p| self.symbol(&p, &binding.symbol))
                        .map(|s| s.id)
                        == Some(function.id);
                let assigns_alias = binding.expr.rsplit('.').next() == Some(leaf)
                    && self
                        .lookup(
                            alias_path,
                            &binding.scope,
                            &binding.expr,
                            binding.line.saturating_sub(1),
                            depth + 1,
                        )
                        .map(|s| s.id)
                        == Some(function.id);
                if imports_alias || assigns_alias {
                    return None;
                }
        }

        for (caller_path, call) in self.caller_candidates(leaf) {
                if call.callee.rsplit('.').next() != Some(leaf) {
                    continue;
                }
                if self
                    .lookup(caller_path, &call.scope, &call.callee, call.line, depth + 1)
                    .and_then(|s| self.call_target(s))
                    .map(|s| s.id)
                    != Some(function.id)
                {
                    continue;
                }
                let arg = call.keywords.get(name).or_else(|| call.args.get(index))?;
                let t = self.as_type(self.lookup(
                    caller_path,
                    &call.scope,
                    arg,
                    call.line,
                    depth + 1,
                )?)?;
                types.insert(t.id);
                inferred = Some(t);
        }
        if types.len() == 1 {
            inferred
        } else {
            None
        }
    }
    /// `x.m` with x narrowed to classes of the repository: the method each class defines,
    /// when they all give the same one.
    /// `Name(args).method` — an instance built in place: `Name` must resolve to a class (not an instance)
    /// and `method` to a method of it or of its bases; anything else stays unresolved.
    fn constructed_target(&self, path: &str, scope: &str, callee: &str, line: usize) -> Option<Symbol> {
        let (receiver, method) = callee.rsplit_once(").")?;
        if method.is_empty() || !method.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        let mut depth = 0i32;
        let mut open = None;
        for (index, c) in receiver.char_indices().rev() {
            match c {
                ')' => depth += 1,
                '(' if depth == 0 => {
                    open = Some(index);
                    break;
                }
                '(' => depth -= 1,
                _ => {}
            }
        }
        let name = &receiver[..open?];
        if name.is_empty() || !name.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_')) {
            return None;
        }
        let class = self.lookup(path, scope, name, line, 0)?;
        if class.kind != NodeType::Class || class.instance || class.uncertain {
            return None;
        }
        self.method_of(&class, method, &mut HashSet::new())
    }

    fn narrowed_target(&self, path: &str, scope: &str, classes: &[String], method: &str, line: usize) -> Option<Symbol> {
        if method.contains('.') {
            return None;
        }
        let mut found: Option<Symbol> = None;
        for class in classes {
            let class = self.as_type(self.lookup(path, scope, class, line, 0)?)?;
            let target = self.method_of(&class, method, &mut HashSet::new())?;
            if found.as_ref().is_some_and(|f| f.id != target.id) {
                return None;
            }
            found = Some(target);
        }
        found
    }
    /// class of an unresolved call site, only when proven: `external_binding` when the
    /// callee root is bound in the file only by imports of one absolute module whose first segment names no
    /// directory or Python file of the repository; `builtin` for a bare call of a Python builtin the file never
    /// binds or defines. `None` is unknown.
    fn receiver_class(&self, path: &str, callee: &str) -> Option<serde_json::Value> {
        let root: String = callee.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let rest = &callee[root.len()..];
        if root.is_empty() || root.starts_with(|c: char| c.is_ascii_digit()) || !(rest.is_empty() || rest.starts_with(['.', '('])) {
            return None;
        }
        let e = self.files.get(path)?;
        if self.defined_leaves.borrow().is_empty() {
            let leaves = self
                .symbols
                .iter()
                .map(|s| (s.path.clone(), s.q.rsplit('.').next().unwrap_or("").to_owned()))
                .chain(std::iter::once((String::new(), String::new())))
                .collect();
            *self.defined_leaves.borrow_mut() = leaves;
        }
        if self.defined_leaves.borrow().contains(&(path.to_owned(), root.clone())) {
            return None;
        }
        let bindings: Vec<&Binding> = e.bindings.iter().filter(|b| b.name == root).collect();
        if bindings.is_empty() {
            return (rest.is_empty() && PYTHON_BUILTINS.contains(&root.as_str()))
                .then(|| serde_json::json!({"receiverClass": "builtin"}));
        }
        let module = &bindings[0].module;
        if module.is_empty()
            || module.starts_with('.')
            || bindings.iter().any(|b| b.module != *module || b.parameter)
            || self.repository_names().contains(module.split('.').next()?)
        {
            return None;
        }
        Some(serde_json::json!({"receiverClass": "external_binding", "receiverBinding": root, "receiverModule": module}))
    }
    /// every directory name and Python file stem of the repository.
    fn repository_names(&self) -> std::cell::Ref<'_, HashSet<String>> {
        if self.repository_names.borrow().is_empty() {
            let mut names = HashSet::new();
            for path in self.files.keys() {
                for component in Path::new(path).components() {
                    if let std::path::Component::Normal(part) = component {
                        let part = part.to_string_lossy();
                        names.insert(part.strip_suffix(".py").unwrap_or(&part).to_owned());
                    }
                }
            }
            names.insert(String::new());
            *self.repository_names.borrow_mut() = names;
        }
        self.repository_names.borrow()
    }
    /// target of `super().method(…)` in the function `scope` (`Class.f`): the method the bases
    /// of the class define or inherit, when every base resolves and they agree on one.
    fn super_target(&self, path: &str, scope: &str, method: &str) -> Option<Symbol> {
        if method.is_empty() || method.contains(['.', '(']) {
            return None;
        }
        let class_q = scope.rsplit_once('.')?.0;
        let class = self.symbol(path, class_q).filter(|c| c.kind == NodeType::Class)?;
        let outer = class.q.rsplit_once('.').map(|v| v.0).unwrap_or("");
        let bases = self.files.get(path)?.classes.get(&class.q)?.clone();
        let mut found: Option<Symbol> = None;
        for base in bases {
            let base = self.lookup(path, outer, &base, usize::MAX, 0).and_then(|b| self.as_type(b))?;
            if let Some(target) = self.method_of(&base, method, &mut HashSet::new()) {
                if found.as_ref().is_some_and(|f| f.id != target.id) {
                    return None;
                }
                found = Some(target);
            }
        }
        found
    }
    /// the class or one of its ancestors names a base ending with `TestCase` (unittest and
    /// its subclasses such as IsolatedAsyncioTestCase).
    fn unittest_case(&self, class: &Symbol, seen: &mut HashSet<NodeId>) -> bool {
        if !seen.insert(class.id) || seen.len() > 32 {
            return false;
        }
        let outer = class.q.rsplit_once('.').map(|v| v.0).unwrap_or("");
        let bases = self.files.get(&class.path).and_then(|e| e.classes.get(&class.q)).cloned().unwrap_or_default();
        bases.iter().any(|base| {
            base.rsplit('.').next().is_some_and(|leaf| leaf.ends_with("TestCase"))
                || self
                    .lookup(&class.path, outer, base, usize::MAX, 0)
                    .and_then(|b| self.as_type(b))
                    .is_some_and(|b| self.unittest_case(&b, seen))
        })
    }
    /// the explicit pytest fixture `name` visible from `path`: a module-level fixture of the
    /// module, else of the nearest `conftest.py` in its directory or an ancestor.
    fn pytest_fixture(&self, path: &str, name: &str, fixtures: &HashMap<NodeId, String>) -> Option<Symbol> {
        let fixture = |file: &str| self.symbol(file, name).filter(|s| fixtures.contains_key(&s.id));
        if let Some(found) = fixture(path) {
            return Some(found);
        }
        let mut dir = Path::new(path).parent();
        while let Some(current) = dir {
            if let Some(found) = fixture(&current.join("conftest.py").to_string_lossy()) {
                return Some(found);
            }
            dir = current.parent();
        }
        None
    }
    /// framework-invoked dependencies of a test or fixture: the effective unittest lifecycle
    /// hooks of its TestCase class, and the explicit pytest fixtures its parameters request.
    fn lifecycle_fixtures(&self, s: &Symbol, fixtures: &HashMap<NodeId, String>) -> Vec<serde_json::Value> {
        let mut found = Vec::new();
        let (class_q, name) = s.q.rsplit_once('.').unwrap_or(("", s.q.as_str()));
        let class = (!class_q.is_empty())
            .then(|| self.symbol(&s.path, class_q))
            .flatten()
            .filter(|c| c.kind == NodeType::Class);
        let unittest = name.starts_with("test")
            && class.as_ref().is_some_and(|c| self.unittest_case(c, &mut HashSet::new()));
        if unittest {
            let class = class.as_ref().unwrap();
            for hook in ["setUp", "asyncSetUp", "setUpClass"] {
                if let Some(target) = self.method_of(class, hook, &mut HashSet::new()) {
                    found.push(serde_json::json!({"hook": hook, "nodeId": target.id, "qualifiedName": target.q,
                        "rule": "unittest_inherited_lifecycle"}));
                }
            }
        } else if name.starts_with("test_") || fixtures.contains_key(&s.id) {
            let parameters: Vec<String> = self
                .files
                .get(&s.path)
                .map(|e| {
                    e.bindings
                        .iter()
                        .filter(|b| b.parameter && b.scope == s.q)
                        .map(|b| b.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            for parameter in parameters {
                if parameter.starts_with('*') || matches!(parameter.as_str(), "self" | "cls" | "request") {
                    continue;
                }
                if let Some(target) = self.pytest_fixture(&s.path, &parameter, fixtures).filter(|t| t.id != s.id) {
                    found.push(serde_json::json!({"hook": parameter, "nodeId": target.id, "qualifiedName": target.q,
                        "rule": "pytest_explicit_fixture", "scope": fixtures[&target.id]}));
                }
            }
        }
        found
    }
    /// the method a class defines or inherits from its repository bases (none when two
    /// bases give different ones).
    fn method_of(&self, class: &Symbol, method: &str, seen: &mut HashSet<NodeId>) -> Option<Symbol> {
        if !seen.insert(class.id) || seen.len() > 32 {
            return None;
        }
        if let Some(own) = self.symbol(&class.path, &format!("{}.{}", class.q, method)) {
            return Some(own);
        }
        let mut found: Option<Symbol> = None;
        let scope = class.q.rsplit_once('.').map(|v| v.0).unwrap_or("");
        let bases = self.files.get(&class.path).and_then(|e| e.classes.get(&class.q)).cloned().unwrap_or_default();
        for base in bases {
            let Some(base) = self.lookup(&class.path, scope, &base, usize::MAX, 0).and_then(|b| self.as_type(b)) else { continue };
            if let Some(target) = self.method_of(&base, method, seen) {
                if found.as_ref().is_some_and(|f| f.id != target.id) {
                    return None;
                }
                found = Some(target);
            }
        }
        found
    }
    /// the name `typing`/`typing_extensions` export that `expr` (`G`, `t.Generic`)
    /// denotes in the lexical scopes around `scope`, when every binding of its head there is that import.
    fn typing_name(&self, path: &str, scope: &str, expr: &str) -> Option<String> {
        let evidence = self.files.get(path)?;
        let (head, tail) = expr.split_once('.').unwrap_or((expr, ""));
        let mut lexical = scope.to_owned();
        loop {
            let bound: Vec<_> = evidence.bindings.iter().filter(|b| b.scope == lexical && b.name == head).collect();
            if !bound.is_empty() {
                let variants: HashSet<_> = bound.iter().map(|b| (&b.module, &b.symbol, &b.expr)).collect();
                let b = bound[0];
                if variants.len() != 1 || !matches!(b.module.as_str(), "typing" | "typing_extensions") {
                    return None;
                }
                return match (b.symbol.is_empty(), tail.is_empty()) {
                    (false, true) => Some(b.symbol.clone()),
                    (true, false) if !tail.contains('.') => Some(tail.to_owned()),
                    _ => None,
                };
            }
            if lexical.is_empty() {
                return None;
            }
            lexical = lexical.rsplit_once('.').map(|v| v.0.to_owned()).unwrap_or_default();
        }
    }
    /// for a closed class chain (every base `typing.Generic[…]` or a unique repository
    /// class, no class keyword, no `__class_getitem__`), whether it is generic; `None` when the chain is not closed.
    fn generic_chain(&self, class: &Symbol, seen: &mut HashSet<NodeId>) -> Option<bool> {
        if !seen.insert(class.id) || seen.len() > 32 {
            return None;
        }
        let evidence = self.files.get(&class.path)?;
        let head = evidence.heads.get(&class.q)?;
        let own = format!("{}.__class_getitem__", class.q);
        if head.keywords
            || self.symbols_by_key.contains_key(&(class.path.clone(), own))
            || evidence.bindings.iter().any(|b| b.scope == class.q && b.name == "__class_getitem__")
        {
            return None;
        }
        let scope = class.q.rsplit_once('.').map(|v| v.0).unwrap_or("");
        let mut generic = head.type_params;
        for (base, subscripted) in &head.bases {
            if base.is_empty() {
                return None;
            }
            if *subscripted && self.typing_name(&class.path, scope, base).as_deref() == Some("Generic") {
                generic = true;
                continue;
            }
            let target = self.lookup(&class.path, scope, base, usize::MAX, 0)?;
            if target.instance || target.uncertain || target.kind != NodeType::Class {
                return None;
            }
            generic |= self.generic_chain(&target, seen)?;
        }
        Some(generic)
    }
    /// `N[…](…)` with `N` a proven generic repository class calls `N`.
    fn generic_target(&self, path: &str, scope: &str, value: &str, line: usize) -> Option<Symbol> {
        let class = self.lookup(path, scope, value, line, 0)?;
        if class.instance || class.uncertain || class.kind != NodeType::Class {
            return None;
        }
        (self.generic_chain(&class, &mut HashSet::new())? ).then_some(class)
    }
    /// what calling a looked-up name calls: the definition, an instance's `__call__`
    /// (defined by its class), nothing provable for the result of a call or an inferred parameter.
    fn call_target(&self, symbol: Symbol) -> Option<Symbol> {
        if symbol.uncertain {
            return None;
        }
        if symbol.instance {
            return if symbol.kind == NodeType::Class {
                self.symbol(&symbol.path, &format!("{}.__call__", symbol.q))
            } else {
                None
            };
        }
        Some(symbol)
    }
    fn lookup(&self, path: &str, scope: &str, expr: &str, line: usize, depth: usize) -> Option<Symbol> {
        if depth > 12 || expr.is_empty() { return None; }
        if !self.cache_enabled() { return self.lookup_uncached(path, scope, expr, line, depth); }
        let key = (path.to_owned(), scope.to_owned(), expr.to_owned(), line, depth);
        if let Some(value) = self.lookup_cache.borrow().get(&key).cloned() { return value; }
        let result = self.lookup_uncached(path, scope, expr, line, depth);
        self.lookup_cache.borrow_mut().insert(key, result.clone());
        result
    }
    fn lookup_uncached(
        &self,
        path: &str,
        scope: &str,
        expr: &str,
        line: usize,
        depth: usize,
    ) -> Option<Symbol> {
        if depth > 12 || expr.is_empty() {
            return None;
        }
        let expr = expr.trim().trim_matches(|c| c == '\'' || c == '"');
        let expr = expr.strip_suffix(" | None").unwrap_or(expr);
        if let Some(branches) = expr.strip_prefix("$or:") {
            let (a, b) = branches.split_once(';')?;
            let mut a = self.lookup(path, scope, a, line, depth + 1)?;
            let mut b = self.lookup(path, scope, b, line, depth + 1)?;
            a = self.as_type(a)?;
            b = self.as_type(b)?;
            return if a.id == b.id { Some(a) } else { None };
        }
        let evidence = self.files.get(path)?;
        if let Some(rest) = expr
            .strip_prefix("self.")
            .or_else(|| expr.strip_prefix("cls."))
        {
            let class = self.receiver_class_scope(path, evidence, scope, &expr[..expr.len() - rest.len() - 1])?;
            if let Some(method) = self.symbol(path, &format!("{class}.{rest}")) {
                return Some(method);
            }
            let (member, method) = rest.split_once('.').unwrap_or((rest, ""));
            let init = format!("{class}.__init__");
            let name = format!("self.{member}");
            let found: Vec<_> = evidence
                .bindings
                .iter()
                .filter(|b| {
                    (b.scope == init
                        || b.scope == format!("{class}.setUp")
                        || b.scope == format!("{class}.setUpClass"))
                        && b.name == name
                })
                .collect();
            let expressions: HashSet<_> = found.iter().map(|b| b.expr.as_str()).collect();
            if expressions.len() != 1 {
                return None;
            }
            if found.iter().any(|b| b.opaque) {
                return None;
            }
            let receiver = self.as_type(self.lookup(
                path,
                &found[0].scope,
                expressions.into_iter().next()?,
                usize::MAX,
                depth + 1,
            )?)?;
            // another method may give the attribute another value
            if !found.iter().any(|b| b.declared) {
                let prefix = format!("{class}.");
                let fits = evidence.bindings.iter()
                    .filter(|b| b.name == name && b.scope.starts_with(&prefix) && !found.iter().any(|f| std::ptr::eq(*f, *b)))
                    // the functions of a class written inside this one have another `self`
                    .filter(|b| !self.inner_class(path, class, &b.scope))
                    .all(|b| self.fits(path, b, &receiver, depth));
                if !fits {
                    return None;
                }
            }
            if method.is_empty() {
                let mut receiver = receiver;
                receiver.instance = found.iter().any(|b| b.instance);
                return Some(receiver);
            }
            return self.symbol(&receiver.path, &format!("{}.{}", receiver.q, method));
        }

        let (head, tail) = expr.split_once('.').unwrap_or((expr, ""));
        let mut lexical = scope.to_string();
        loop {
            // the names of an enclosing class are not visible from a function nested in it
            let enclosing_class = lexical != scope
                && self.symbol(path, &lexical).is_some_and(|s| matches!(s.kind, NodeType::Class | NodeType::Interface));
            if enclosing_class {
                lexical = lexical.rsplit_once('.').map(|v| v.0.to_string()).unwrap_or_default();
                continue;
            }
            let bound: Vec<_> = evidence
                .bindings
                .iter()
                .filter(|b| b.scope == lexical && b.name == head)
                .collect();
            let (rebound, bound): (Vec<_>, Vec<_>) = bound.into_iter().partition(|b| b.rebound.is_some());
            if !bound.is_empty() {
                // a name bound to a value that is not read
                if bound.iter().any(|b| b.opaque) {
                    return None;
                }
                // Conflicting assignments/parameter shadowing are evidence of ambiguity.
                let variants: HashSet<_> = bound
                    .iter()
                    .map(|b| (&b.module, &b.symbol, &b.expr))
                    .collect();
                if variants.len() != 1 {
                    return None;
                }
                let b = bound
                    .iter()
                    .filter(|b| b.line <= line || lexical != scope)
                    .last()?;
                let instance = b.instance;
                let inferred_parameter = b.module.is_empty() && b.expr.is_empty();
                let mut receiver = if !b.module.is_empty() {
                    let target = self.module(path, &b.module)?;
                    if b.symbol.is_empty() {
                        if let Some(found) = self.through_submodule(path, evidence, &b.scope, &b.module, &target, tail) {
                            return Some(found);
                        }
                    }
                    let qualified = if b.symbol.is_empty() {
                        tail.to_string()
                    } else if tail.is_empty() {
                        b.symbol.clone()
                    } else {
                        format!("{}.{}", b.symbol, tail)
                    };
                    // a name the target module binds by its own import or assignment (a
                    // package's `__init__.py` re-exporting `from .mod import f as f`), resolved in its module scope
                    return self
                        .symbol(&target, &qualified)
                        .or_else(|| (!qualified.is_empty()).then(|| self.lookup(&target, "", &qualified, usize::MAX, depth + 1)).flatten());
                } else if b.expr.is_empty() {
                    self.parameter_type(path, &lexical, &b.name, depth + 1)?
                } else {
                    let value = self.lookup(path, &lexical, &b.expr, b.line.saturating_sub(1), depth + 1)?;
                    if b.entered { self.entered(&self.as_type(value)?, depth)? } else { value }
                };
                // a function that declares the name `global` may leave another value in it
                if !b.declared && !rebound.iter().all(|r| self.fits(path, r, &receiver, depth)) {
                    return None;
                }
                if receiver.kind == NodeType::Function && receiver.q.ends_with(".from_environment")
                {
                    receiver = self.as_type(receiver)?;
                }
                if tail.is_empty() {
                    // the name holds an instance of / the result of calling `receiver`, or
                    // a parameter inferred from call sites (an instance or the class itself); see `call_target`
                    receiver.instance |= instance;
                    receiver.uncertain |= inferred_parameter;
                    return Some(receiver);
                }
                if receiver.kind == NodeType::Class {
                    // Only known class factories may preserve a constructed receiver type.
                    return self.symbol(&receiver.path, &format!("{}.{}", receiver.q, tail));
                }
                return None;
            }
            let candidate = if lexical.is_empty() {
                head.to_string()
            } else {
                format!("{lexical}.{head}")
            };
            if let Some(s) = self.symbol(path, &candidate) {
                if tail.is_empty() {
                    return Some(s);
                }
                if s.kind == NodeType::Class {
                    return self.symbol(path, &format!("{}.{}", s.q, tail));
                }
                return None;
            }
            if lexical.is_empty() {
                return self.star_import(path, evidence, head, tail, line, depth);
            }
            lexical = lexical
                .rsplit_once('.')
                .map(|v| v.0.to_string())
                .unwrap_or_default();
        }
    }

    /// the class whose instance (or class object) `name` (`self`, `cls`) is in `scope`: the first
    /// parameter of a method around it, not of a `@staticmethod`, never bound again. A function in between with its own
    /// `self` has another one.
    fn receiver_class_scope<'s>(&self, path: &str, evidence: &Evidence, scope: &'s str, name: &str) -> Option<&'s str> {
        let is_class = |q: &str| self.symbol(path, q).is_some_and(|s| matches!(s.kind, NodeType::Class | NodeType::Interface));
        let mut at = scope;
        loop {
            if is_class(at) {
                return None;
            }
            let bound: Vec<&Binding> = evidence.bindings.iter().filter(|b| b.scope == at && b.name == name).collect();
            if !bound.is_empty() {
                let first = evidence.bindings.iter().find(|b| b.scope == at && b.parameter);
                let class = at.rsplit_once('.')?.0;
                let receiver = bound.len() == 1 && first.is_some_and(|f| std::ptr::eq(f, bound[0]));
                return (receiver && is_class(class) && !evidence.statics.iter().any(|s| s == at)).then_some(class);
            }
            at = at.rsplit_once('.')?.0;
        }
    }

    /// what `with value as x` gives to `x`: the result of `__enter__` (`__aenter__`), when the class
    /// of the value writes it and its header or its body (`return self`) says what it is.
    fn entered(&self, class: &Symbol, depth: usize) -> Option<Symbol> {
        let enter = self.method_of(class, "__enter__", &mut HashSet::new()).or_else(|| self.method_of(class, "__aenter__", &mut HashSet::new()))?;
        if self.files.get(&enter.path)?.fluent.iter().any(|f| *f == enter.q) {
            return Some(class.clone());
        }
        let written = enter.return_type.as_deref()?.trim().trim_matches(['\'', '"']).to_owned();
        if written.rsplit('.').next() == Some("Self") {
            return Some(class.clone());
        }
        let scope = enter.q.rsplit_once('.').map(|v| v.0).unwrap_or("");
        self.as_type(self.lookup(&enter.path, scope, &written, usize::MAX, depth + 1)?)
    }

    /// `scope` is inside a class written in the body of `class`.
    fn inner_class(&self, path: &str, class: &str, scope: &str) -> bool {
        let mut inner = scope;
        while let Some((outer, _)) = inner.rsplit_once('.') {
            if inner.len() <= class.len() {
                return false;
            }
            if self.symbol(path, inner).is_some_and(|s| matches!(s.kind, NodeType::Class | NodeType::Interface)) {
                return true;
            }
            inner = outer;
        }
        false
    }

    /// an assignment leaves the type `class` true: `None`, the same class or
    /// one of its subclasses; an unread value may be anything.
    fn fits(&self, path: &str, b: &Binding, class: &Symbol, depth: usize) -> bool {
        if b.null {
            return true;
        }
        if b.opaque || b.expr.is_empty() {
            return false;
        }
        let Some(value) = self.lookup(path, b.rebound.as_deref().unwrap_or(&b.scope), &b.expr, b.line.saturating_sub(1), depth + 1) else { return false };
        value.id == class.id || value.kind == NodeType::Class && self.derives(&value, class, &mut HashSet::new(), depth + 1)
    }

    fn derives(&self, class: &Symbol, from: &Symbol, seen: &mut HashSet<NodeId>, depth: usize) -> bool {
        if !seen.insert(class.id) || seen.len() > 32 {
            return false;
        }
        let scope = class.q.rsplit_once('.').map(|v| v.0).unwrap_or("");
        let bases = self.files.get(&class.path).and_then(|e| e.classes.get(&class.q)).cloned().unwrap_or_default();
        bases.iter().any(|base| {
            self.lookup(&class.path, scope, base, usize::MAX, depth)
                .and_then(|b| self.as_type(b))
                .is_some_and(|b| b.id == from.id || self.derives(&b, from, seen, depth))
        })
    }

    /// a module-scope name no binding or definition of the file provides, brought by the
    /// file's `from m import *` before the line: the public name (no leading `_`) of the one repository module that
    /// defines or binds it. A star import of a module outside the repository, or one declaring `__all__`, may bring
    /// any name: no answer; neither with several modules providing it.
    fn star_import(&self, path: &str, evidence: &Evidence, head: &str, tail: &str, line: usize, depth: usize) -> Option<Symbol> {
        if head.starts_with('_') {
            return None;
        }
        let stars: Vec<&Binding> = evidence.bindings.iter().filter(|b| b.scope.is_empty() && b.name == "*" && b.line <= line).collect();
        let mut found: Vec<Symbol> = Vec::new();
        for b in stars {
            let target = self.module(path, &b.module)?;
            let module = self.files.get(&target)?;
            if module.bindings.iter().any(|x| x.scope.is_empty() && (x.name == "__all__" || x.name == "*")) {
                return None;
            }
            let provided = self.symbol(&target, head).or_else(|| {
                module.bindings.iter().any(|x| x.scope.is_empty() && x.name == head)
                    .then(|| self.lookup(&target, "", head, usize::MAX, depth + 1)).flatten()
            });
            if let Some(s) = provided {
                if !found.iter().any(|f| f.id == s.id) {
                    found.push(s);
                }
            }
        }
        let [s] = found.as_slice() else { return None };
        let s = s.clone();
        if tail.is_empty() {
            return Some(s);
        }
        if s.kind == NodeType::Class {
            return self.symbol(&s.path, &format!("{}.{}", s.q, tail));
        }
        None
    }
}
/// `scope=` literal of a pytest fixture decorator, `function` by default.
fn fixture_scope(decorator: &str) -> String {
    decorator
        .split_once("scope=")
        .and_then(|(_, rest)| {
            let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
            rest[1..].split(quote).next().map(str::to_owned)
        })
        .unwrap_or_else(|| "function".to_owned())
}

/// Python builtin functions and exceptions a bare call can name.
const PYTHON_BUILTINS: &[&str] = &[
    "abs", "aiter", "all", "anext", "any", "ascii", "bin", "bool", "breakpoint", "bytearray", "bytes",
    "callable", "chr", "classmethod", "compile", "complex", "delattr", "dict", "dir", "divmod", "enumerate",
    "eval", "exec", "filter", "float", "format", "frozenset", "getattr", "globals", "hasattr", "hash", "help",
    "hex", "id", "input", "int", "isinstance", "issubclass", "iter", "len", "list", "locals", "map", "max",
    "memoryview", "min", "next", "object", "oct", "open", "ord", "pow", "print", "property", "range", "repr",
    "reversed", "round", "set", "setattr", "slice", "sorted", "staticmethod", "str", "sum", "super", "tuple",
    "type", "vars", "zip", "__import__",
    "ArithmeticError", "AssertionError", "AttributeError", "BaseException", "BlockingIOError",
    "BrokenPipeError", "BufferError", "ConnectionError", "EOFError", "Exception", "FileExistsError",
    "FileNotFoundError", "FloatingPointError", "ImportError", "IndexError", "InterruptedError",
    "IsADirectoryError", "KeyError", "KeyboardInterrupt", "LookupError", "MemoryError", "ModuleNotFoundError",
    "NotADirectoryError", "NotImplementedError", "OSError", "OverflowError", "PermissionError",
    "ProcessLookupError", "RecursionError", "ReferenceError", "RuntimeError", "StopAsyncIteration",
    "StopIteration", "SyntaxError", "SystemError", "SystemExit", "TimeoutError", "TypeError",
    "UnboundLocalError", "UnicodeDecodeError", "UnicodeEncodeError", "UnicodeError", "ValueError",
    "ZeroDivisionError", "ExceptionGroup", "BaseExceptionGroup",
];

pub fn resolve(graph: &mut CodeGraph) {
    let mut resolver = Resolver {
        symbols: Vec::new(),
        files: HashMap::new(),
        symbols_by_key: HashMap::new(),
        aliases_by_leaf: HashMap::new(),
        calls_by_leaf: HashMap::new(),
        module_cache: Default::default(),
        lookup_cache: Default::default(),
        parameter_cache: Default::default(),
        repository_names: Default::default(),
        defined_leaves: Default::default(),
    };
    // explicit pytest fixtures and their scope
    let mut fixtures: HashMap<NodeId, String> = HashMap::new();
    // one caller per Python file for the calls of module scope (decorators included)
    let mut module_callers: Vec<Symbol> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        if node.properties.get_string("language") != Some("python") {
            continue;
        }
        let path = node.properties.get_string("path").unwrap_or("").to_string();
        if node.node_type == NodeType::CodeFile {
            if let Some(data) = node.properties.get_string("python_bindings") {
                if let Ok(e) = serde_json::from_str(data) {
                    module_callers.push(Symbol {
                        id,
                        path: path.clone(),
                        q: String::new(),
                        kind: NodeType::CodeFile,
                        return_type: None,
                        instance: false,
                        uncertain: false,
                    });
                    resolver.files.insert(path, e);
                }
            }
        } else if matches!(
            node.node_type,
            NodeType::Function | NodeType::Class | NodeType::Interface
        ) {
            if node.node_type == NodeType::Function {
                if let Some(decorator) = node
                    .properties
                    .get_string_list_compat("attributes")
                    .unwrap_or_default()
                    .iter()
                    .find(|d| d.starts_with("@pytest.fixture") || d.starts_with("@fixture"))
                {
                    fixtures.insert(id, fixture_scope(decorator));
                }
            }
            resolver.symbols.push(Symbol {
                id,
                path,
                q: node
                    .properties
                    .get_string("qualified_name")
                    .unwrap_or("")
                    .into(),
                kind: node.node_type,
                return_type: node.properties.get_string("return_type").map(str::to_owned),
                instance: false,
                uncertain: false,
            });
        }
    }
    resolver.index_symbols();
    resolver.index_evidence();
    // Derived edges are recomputed on every batch, including target removal/rename.
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.properties.get_string("resolved_by") == Some("python_scoped_v1"))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let mut updates = Vec::new();
    for s in resolver.symbols.iter().chain(module_callers.iter()) {
        // a Class holds the bare decorators of its body
        let class = s.kind == NodeType::Class;
        if s.kind != NodeType::Function && s.kind != NodeType::CodeFile && !class {
            continue;
        }
        let Ok(node) = graph.get_node(s.id) else {
            continue;
        };
        let original_props = node.properties.clone();
        let calls: Vec<serde_json::Value> = if s.kind == NodeType::CodeFile {
            // module-scope sites from the file's AST evidence, all direct
            resolver
                .files
                .get(&s.path)
                .map(|e| {
                    e.calls
                        .iter()
                        .filter(|c| c.scope.is_empty())
                        .map(|c| serde_json::json!({"callee": c.callee, "line": c.line, "isDirect": true}))
                        .collect()
                })
                .unwrap_or_default()
        } else if class {
            let (start, end) = (
                node.properties.get_int("line_start").unwrap_or(0) as usize,
                node.properties.get_int("line_end").unwrap_or(i64::MAX) as usize,
            );
            resolver
                .files
                .get(&s.path)
                .map(|e| {
                    e.calls
                        .iter()
                        // every call of the class body (bare decorators only)
                        .filter(|c| c.scope == s.q && !c.deferred && c.line >= start && c.line <= end)
                        .map(|c| serde_json::json!({"callee": c.callee, "line": c.line, "isDirect": true}))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            node.properties
                .get_string("python_calls")
                .and_then(|v| serde_json::from_str(v).ok())
                .unwrap_or_default()
        };
        if (s.kind == NodeType::CodeFile || class) && calls.is_empty() && !original_props.contains_key("unresolved_call_sites") {
            continue;
        }
        let mut unresolved = Vec::new();
        let mut unresolved_sites = Vec::new();
        let mut occurrences = HashMap::new();
        let (start, end) = if s.kind == NodeType::CodeFile {
            (0, usize::MAX)
        } else {
            (
                node.properties.get_int("line_start").unwrap_or(0) as usize,
                node.properties.get_int("line_end").unwrap_or(i64::MAX) as usize,
            )
        };
        let mut ast_sites: HashMap<(&str, usize), Vec<&CallSite>> = HashMap::new();
        if let Some(e) = resolver.files.get(&s.path) {
            for site in e
                .calls
                .iter()
                .filter(|c| c.scope == s.q && c.line >= start && c.line <= end && !(class && c.deferred))
            {
                ast_sites
                    .entry((&site.callee, site.line))
                    .or_default()
                    .push(site);
            }
        }
        for (ordinal, call) in calls.iter().enumerate() {
            let callee = call["callee"].as_str().unwrap_or("");
            let line = call["line"].as_u64().unwrap_or(0) as usize;
            let occurrence = occurrences.entry((callee, line)).or_insert(0usize);
            let site = ast_sites
                .get(&(callee, line))
                .and_then(|sites| sites.get(*occurrence));
            *occurrence += 1;
            let range = site.and_then(|c| Some((c.column?, c.end_line?, c.end_column?)));
            let site_id = match range {
                Some((column, end_line, end_column)) => {
                    format!("{}:{}:{line}:{column}:{end_line}:{end_column}", s.path, s.q)
                }
                None => format!("{}:{}:{line}:legacy:{ordinal}", s.path, s.q),
            };
            // `N[…](…)` on a proven generic class is a direct call of `N`
            let generic = site
                .and_then(|c| c.generic.as_deref())
                .and_then(|value| resolver.generic_target(&s.path, &s.q, value, line));
            let direct = call["isDirect"].as_bool().unwrap_or(true) || generic.is_some();
            // a receiver narrowed by isinstance resolves on the narrowing classes only
            let narrowed = callee.split_once('.').and_then(|(head, tail)| {
                site.and_then(|c| c.narrow.get(head)).map(|classes| (classes, tail))
            });
            // zero-argument super() calls the method the bases provide
            let super_method = callee.strip_prefix("super().");
            let resolved = match (narrowed, super_method) {
                // the callee's first name belongs to a lambda or a comprehension
                _ if site.is_some_and(|c| c.hidden) => None,
                _ if generic.is_some() => generic,
                (Some((classes, tail)), _) => resolver.narrowed_target(&s.path, &s.q, classes, tail, line),
                (None, Some(method)) => direct.then(|| resolver.super_target(&s.path, &s.q, method)).flatten(),
                (None, None) => direct
                    .then(|| {
                        resolver
                            .lookup(&s.path, &s.q, callee, line, 0)
                            .and_then(|t| resolver.call_target(t))
                            .or_else(|| resolver.constructed_target(&s.path, &s.q, callee, line))
                    })
                    .flatten(),
            };
            // a name of the class body is bound only once its statement has run
            let resolved = resolved.filter(|t| {
                !class
                    || t.path != s.path
                    || t.q.rsplit_once('.').map(|(scope, _)| scope) != Some(s.q.as_str())
                    || graph
                        .get_node(t.id)
                        .ok()
                        .and_then(|n| n.properties.get_int("line_start"))
                        .is_some_and(|l| (l as usize) < line)
            });
            if let Some(target) = resolved.filter(|_| direct) {
                let mut props = PropertyMap::new()
                    .with("resolved_by", "python_scoped_v1")
                    .with("resolver", "python_scoped_v1")
                    .with("resolution_status", "resolved_static")
                    .with("resolver_evidence_version", 1i64)
                    .with("binding", callee)
                    .with("call_site_id", site_id)
                    .with("call_site_line", line as i64)
                    .with("is_direct", true);
                if super_method.is_some() {
                    props = props.with("super_call", true);
                }
                if let Some(name) = site.and_then(|c| c.name_line) {
                    props = props.with("call_site_line", name as i64).with("call_site_start_line", line as i64);
                }
                if let Some((column, end_line, end_column)) = range {
                    props = props
                        .with("call_site_column", column as i64)
                        .with("call_site_end_line", end_line as i64)
                        .with("call_site_end_column", end_column as i64);
                }
                let _ = graph.add_edge(s.id, target.id, EdgeType::Calls, props);
            } else {
                unresolved.push(callee.to_string());
                let mut site_json = serde_json::json!({"callee": callee, "line": line,
                    "callSiteId":site_id, "isDirect":direct, "column":range.map(|r|r.0),
                    "endLine":range.map(|r|r.1), "endColumn":range.map(|r|r.2)});
                if let Some(name) = site.and_then(|c| c.name_line) {
                    site_json["nameLine"] = name.into();
                }
                if let Some(class) = resolver.receiver_class(&s.path, callee) {
                    for (key, value) in class.as_object().into_iter().flatten() {
                        site_json[key] = value.clone();
                    }
                }
                unresolved_sites.push(site_json);
            }
        }
        let lifecycle = if s.kind == NodeType::CodeFile || class {
            Vec::new()
        } else {
            resolver.lifecycle_fixtures(s, &fixtures)
        };
        let had_lifecycle = original_props.contains_key("python_lifecycle_fixtures");
        let mut props = original_props
            .with("unresolved_count", unresolved.len() as i64)
            .with("unresolved_calls", unresolved)
            .with(
                "unresolved_call_sites",
                serde_json::to_string(&unresolved_sites).unwrap_or_default(),
            );
        if !lifecycle.is_empty() || had_lifecycle {
            props = props.with(
                "python_lifecycle_fixtures",
                serde_json::to_string(&lifecycle).unwrap_or_default(),
            );
        }
        updates.push((s.id, props));
    }
    for (id, p) in updates {
        let _ = graph.update_node_properties(id, p);
    }
    // a base written `B` or `m.B` is looked up like a callee at the class
    // statement (imports, aliases, enclosing scopes); a unique repository class gives `Extends`. An instance, an
    // inferred parameter, a function or an ambiguous name gives nothing; an edge the file already has is kept.
    let mut bases = Vec::new();
    for s in resolver.symbols.iter().filter(|s| matches!(s.kind, NodeType::Class | NodeType::Interface)) {
        if resolver.symbols_by_key.get(&(s.path.clone(), s.q.clone())).map(Vec::len) != Some(1) {
            continue;
        }
        let Some(written) = resolver.files.get(&s.path).and_then(|e| e.classes.get(&s.q)) else { continue };
        let scope = s.q.rsplit_once('.').map(|v| v.0).unwrap_or("");
        let line = graph.get_node(s.id).ok().and_then(|n| n.properties.get_int("line_start")).unwrap_or(0) as usize;
        for (order, base) in written.iter().enumerate() {
            let Some(target) = resolver.lookup(&s.path, scope, base, line, 0) else { continue };
            if target.instance || target.uncertain || target.id == s.id || !matches!(target.kind, NodeType::Class | NodeType::Interface) {
                continue;
            }
            let linked = graph
                .get_edges_between(s.id, target.id)
                .unwrap_or_default()
                .iter()
                .any(|e| graph.get_edge(*e).is_ok_and(|e| e.edge_type == EdgeType::Extends));
            if !linked && !bases.iter().any(|(a, b, _, _)| *a == s.id && *b == target.id) {
                bases.push((s.id, target.id, order, base.clone()));
            }
        }
    }
    for (child, parent, order, written) in bases {
        let _ = graph.add_edge(
            child,
            parent,
            EdgeType::Extends,
            PropertyMap::new()
                .with("resolved_by", "python_scoped_v1")
                .with("resolver", "python_scoped_v1")
                .with("resolver_evidence_version", 1i64)
                .with("order", order.to_string())
                .with("binding", written),
        );
    }
    let modules: Vec<_> = graph
        .iter_nodes()
        .filter(|(_, n)| {
            n.node_type == NodeType::Module && n.properties.get_string("language") == Some("python")
        })
        .map(|(id, n)| (id, n.properties.clone()))
        .collect();
    for (id, props) in modules {
        let path = props.get_string("path").unwrap_or("");
        let module = props.get_string("name").unwrap_or("");
        let external = !module.starts_with('.') && resolver.module(path, module).is_none();
        let _ = graph.update_node_properties(
            id,
            props
                .clone()
                .with("is_external", external.to_string())
                .with("external", external.to_string()),
        );
    }
    let files: Vec<_> = graph
        .iter_nodes()
        .filter(|(_, n)| {
            n.node_type == NodeType::CodeFile
                && n.properties.get_string("language") == Some("python")
        })
        .map(|(id, n)| {
            (
                id,
                n.properties.get_string("path").unwrap_or("").to_string(),
            )
        })
        .collect();
    for (id, path) in files {
        if let Some(e) = resolver.files.get(&path) {
            for b in e.bindings.iter().filter(|b| !b.module.is_empty()) {
                if let Some(target) = resolver
                    .module(&path, &b.module)
                    .and_then(|p| resolver.symbol(&p, &b.symbol))
                {
                    let _ = graph.add_edge(
                        id,
                        target.id,
                        EdgeType::Imports,
                        PropertyMap::new()
                            .with("resolved_by", "python_scoped_v1")
                            .with("imported_symbol", b.symbol.clone())
                            .with("alias", b.name.clone()),
                    );
                }
            }
        }
    }
}

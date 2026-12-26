// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the receiver expression of a member call, written as a
//! small tree the server types (`receiverExpr` of an open site).
//!
//! Forms (`k`): `type` (a declared type `t` with `ptr` pointers), `auto` (an `auto` declaration with its initializer
//! `e` and `ptr` pointers), `elem` (the variable of a range `for` over `e`), `field` (`e.name` / `e->name`), `call`
//! (`e.name(…)` / `e->name(…)` with `n` arguments and their `types`), `free` (`f(…)`), `deref` (`*e`), `index`
//! (`e[i]`), `this`, `member` (a name the caller does not declare: a data member of its class, if any), `const` (`std::as_const(e)`). Anything
//! else is unknown and the whole expression is dropped.

use std::collections::HashSet;

use serde_json::{json, Value};
use tree_sitter::Node;

use super::{argument_count, argument_types, block_declarations, compact_type, declared_together, declares, declares_array, function_declarator, init_captures, text};

const DEPTH: usize = 12;

/// The names an expression is read with: the template parameters around it, and the lambdas whose result is being written: their
/// parameters are what a call gives (`param`), not what the place of the lambda says (`given`).
#[derive(Clone, Default)]
struct Names {
    templates: HashSet<String>,
    lambdas: Vec<usize>,
}

thread_local! {
    /// the trees are written for the instances of a template: what depends on its parameters names them
    static INSTANCES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// the lambdas being read through their calls, one in another (`f` calls `g`, which calls `f`)
    static CALLED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `read` with the parameters of the templates around written as they are (`T`, `auto#1` for the second parameter `auto`).
pub(super) fn for_instances<R>(read: impl FnOnce() -> R) -> R {
    let before = INSTANCES.replace(true);
    let out = read();
    INSTANCES.set(before);
    out
}

impl Names {
    fn contains(&self, name: &str) -> bool {
        !INSTANCES.get() && self.templates.contains(name)
    }

    fn within(&self, lambda: usize) -> Names {
        let mut inner = self.clone();
        inner.lambdas.push(lambda);
        inner
    }
}

fn template_parameters(n: Node, source: &[u8]) -> Names {
    Names { templates: super::template_parameters(n, source), lambdas: Vec::new() }
}
/// the functions of the standard library whose result the server knows (`cpp_library.rs`).
const LIBRARY_FUNCTIONS: [&str; 7] = ["std::back_inserter", "std::front_inserter", "std::inserter", "std::getenv", "std::strlen", "std::strerror", "std::locale::classic"];

/// the expression tree of each argument of `call` (null when unknown), for the overload
/// choice of the server; None when no argument has one.
pub(super) fn argument_expressions(call: Node, source: &[u8]) -> Option<Vec<Value>> {
    if let Some(before) = super::arguments_before_pack(call) {
        // (the arguments before the pack)
        let list = call.child_by_field_name("arguments")?;
        let templates = template_parameters(call, source);
        let mut c = list.walk();
        let items: Vec<Node> = list.named_children(&mut c).filter(|x| x.kind() != "comment").take(before).collect();
        return (before > 0).then(|| items.into_iter().map(|a| expression(a, call, source, &templates, 1).unwrap_or(Value::Null)).collect());
    }
    argument_expressions_at(call, source, 1)
}

/// the depth goes on through the arguments of nested calls: 200 calls in one another took a minute.
fn argument_expressions_at(call: Node, source: &[u8], depth: usize) -> Option<Vec<Value>> {
    let list = call.child_by_field_name("arguments").filter(|l| l.kind() == "argument_list")?;
    list_expressions_at(list, call, source, depth).filter(|out| out.iter().any(|v| !v.is_null()))
}

/// The expression tree of each element of an argument or initializer list (null when unknown); None with a pack.
pub(super) fn list_expressions(list: Node, at: Node, source: &[u8]) -> Option<Vec<Value>> {
    list_expressions_at(list, at, source, 1)
}

fn list_expressions_at(list: Node, at: Node, source: &[u8], depth: usize) -> Option<Vec<Value>> {
    if list.has_error() {
        return None;
    }
    let templates = template_parameters(at, source);
    let mut c = list.walk();
    let items: Vec<Node> = list.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
    if items.iter().any(|x| matches!(x.kind(), "parameter_pack_expansion" | "initializer_pair")) {
        return None;
    }
    Some(items.into_iter().map(|a| expression(a, at, source, &templates, depth).unwrap_or(Value::Null)).collect())
}

/// The type `T` of `std::make_unique<T>(…)` / `std::make_shared<T>(…)`.
pub(super) fn made_type<'a>(call: Node<'a>, source: &[u8]) -> Option<Node<'a>> {
    let (name, args) = template_call(call.child_by_field_name("function")?, source)?;
    let mut c = args.walk();
    let types: Vec<Node> = args.named_children(&mut c).collect();
    let [t] = types[..] else { return None };
    matches!(name.as_str(), "std::make_unique" | "std::make_shared" | "make_unique" | "make_shared").then(|| if t.kind() == "type_descriptor" { t.child_by_field_name("type").unwrap_or(t) } else { t })
}

/// The expressions the `return` statements of `body` give, outside nested functions and classes; None without any, with
/// more than `most`, or with a `return` of nothing.
fn returned_expressions(body: Node, most: usize) -> Option<Vec<Node>> {
    let mut found = Vec::new();
    let mut pending = vec![body];
    while let Some(x) = pending.pop() {
        match x.kind() {
            "return_statement" => {
                let mut c = x.walk();
                let value = x.named_children(&mut c).find(|v| v.kind() != "comment");
                found.push(value?);
                if found.len() > most {
                    return None;
                }
            }
            "lambda_expression" | "class_specifier" | "struct_specifier" | "function_definition" if x.id() != body.id() => {}
            _ => {
                let mut c = x.walk();
                pending.extend(x.named_children(&mut c));
            }
        }
    }
    (!found.is_empty()).then_some(found)
}

/// what the function `n` passes to the functions it is given: for each call of a parameter (`f(row)`,
/// `std::forward<F>(f)(row)`, `std::invoke(f, row)`) its position and the arguments, as an instance reads them.
pub(super) fn calls_of_parameters(n: Node, source: &[u8]) -> Option<Value> {
    let body = n.child_by_field_name("body").filter(|_| n.kind() == "function_definition")?;
    let list = function_declarator(n)?.child_by_field_name("parameters")?;
    let mut c = list.walk();
    let names: Vec<Option<String>> = list.named_children(&mut c).filter(|p| p.kind() != "comment").map(|p| {
        // (only of a type that may be called: a parameter of a template, `auto`)
        let ty = p.child_by_field_name("type")?;
        matches!(ty.kind(), "type_identifier" | "placeholder_type_specifier").then(|| super::declared_identifier(p.child_by_field_name("declarator")?).map(|d| text(d, source))).flatten()
    }).collect();
    if names.iter().all(Option::is_none) {
        return None;
    }
    let mut out = Vec::new();
    let mut pending = vec![body];
    while let Some(x) = pending.pop() {
        let mut c = x.walk();
        pending.extend(x.named_children(&mut c));
        if x.kind() != "call_expression" || out.len() >= 16 {
            continue;
        }
        let Some(function) = x.child_by_field_name("function") else { continue };
        let flat: String = text(function, source).split_whitespace().collect();
        let mut args = super::receiver_expr::for_instances(|| argument_expressions(x, source));
        let count = argument_count(x);
        let name = if flat == "std::invoke" {
            let first = x.child_by_field_name("arguments").and_then(|a| a.named_child(0)).map(|a| text(a, source));
            args = args.map(|a| a.into_iter().skip(1).collect());
            first
        } else {
            Some(flat.strip_prefix("std::forward<").and_then(|r| r.split_once(">(")).and_then(|(_, r)| r.strip_suffix(')')).unwrap_or(&flat).to_owned())
        };
        if let Some(at) = name.and_then(|name| names.iter().position(|p| p.as_deref() == Some(name.as_str()))) {
            out.push(json!({"at": at, "n": count, "args": args}));
        }
    }
    out.reverse();
    (!out.is_empty()).then(|| Value::Array(out))
}

/// the position of the parameter `f` of a function template whose every `return` gives the result
/// of calling it (`f(…)`, `std::forward<F>(f)(…)`, `std::invoke(f, …)`), with a deduced return type.
pub(super) fn returns_call_of(n: Node, source: &[u8]) -> Option<usize> {
    if n.kind() != "function_definition" || n.parent().is_none_or(|p| p.kind() != "template_declaration") {
        return None;
    }
    let written: String = text(n.child_by_field_name("type")?, source).split_whitespace().collect();
    if !matches!(written.as_str(), "auto" | "decltype(auto)" | "auto&&") {
        return None;
    }
    let declarator = function_declarator(n)?;
    let mut c = declarator.walk();
    if declarator.children(&mut c).any(|x| x.kind() == "trailing_return_type") {
        return None;
    }
    let list = declarator.child_by_field_name("parameters")?;
    let mut c = list.walk();
    let names: Vec<Option<String>> = list.named_children(&mut c).filter(|p| p.kind() != "comment").map(|p| {
        let mut d = p.child_by_field_name("declarator")?;
        while d.kind() != "identifier" {
            let mut c = d.walk();
            let inner = d.named_children(&mut c).last()?;
            d = inner;
        }
        Some(text(d, source))
    }).collect();
    let called = |value: Node| -> Option<String> {
        let function = value.child_by_field_name("function").filter(|_| value.kind() == "call_expression")?;
        let flat: String = text(function, source).split_whitespace().collect();
        if flat == "std::invoke" {
            let first = value.child_by_field_name("arguments")?.named_child(0)?;
            return Some(text(first, source));
        }
        let inner = flat.strip_prefix("std::forward<").and_then(|r| r.split_once(">(")).and_then(|(_, r)| r.strip_suffix(')'));
        Some(inner.unwrap_or(&flat).to_owned())
    };
    let mut position = None;
    for value in returned_expressions(n.child_by_field_name("body")?, 8)? {
        let name = called(value)?;
        let at = names.iter().position(|p| p.as_deref() == Some(name.as_str()))?;
        if position.is_some_and(|p| p != at) {
            return None;
        }
        position = Some(at);
    }
    position
}

/// the expression of each `return` of the definition `n` whose written return type is
/// `auto` (not `decltype(auto)`, no trailing return type, not a template), outside nested lambdas and classes; null for
/// an expression the parser cannot write. None for another definition or one without a returned value.
pub(super) fn return_expressions(n: Node, source: &[u8]) -> Option<Value> {
    if n.kind() != "function_definition" {
        return None;
    }
    // of a template the types stay written with its parameters: the server knows what they stand for at a call
    let of_template = n.parent().is_some_and(|p| p.kind() == "template_declaration");
    let around = |x: Node| if of_template { Names::default() } else { template_parameters(x, source) };
    let t = n.child_by_field_name("type")?;
    let declarator = function_declarator(n)?;
    // `auto f(R& r) -> decltype(r.next())`: the expression written there
    {
        let mut c = declarator.walk();
        let trailing = declarator.children(&mut c).find(|x| x.kind() == "trailing_return_type");
        if let Some(trailing) = trailing {
            let mut inner = trailing;
            while inner.kind() != "decltype" {
                if inner.named_child_count() != 1 {
                    return None;
                }
                inner = inner.named_child(0)?;
            }
            let e = inner.named_child(0).filter(|_| inner.named_child_count() == 1)?;
            let at = n.child_by_field_name("body")?;
            return expression(e, at, source, &around(n), 1).map(|v| Value::Array(vec![v]));
        }
    }
    let written = text(t, source).split_whitespace().collect::<String>();
    if t.kind() != "placeholder_type_specifier" || !matches!(written.as_str(), "auto" | "decltype(auto)") {
        return None;
    }
    let mut c = declarator.walk();
    if declarator.children(&mut c).any(|x| x.kind() == "trailing_return_type") {
        return None;
    }
    let body = n.child_by_field_name("body")?;
    let mut returns = Vec::new();
    let mut pending = vec![body];
    while let Some(x) = pending.pop() {
        if returns.len() > 32 {
            return None;
        }
        match x.kind() {
            "return_statement" => returns.push(x),
            "lambda_expression" | "class_specifier" | "struct_specifier" | "function_definition" if x.id() != body.id() => continue,
            _ => {
                let mut c = x.walk();
                pending.extend(x.named_children(&mut c));
            }
        }
    }
    if returns.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for r in returns {
        let mut c = r.walk();
        let Some(e) = r.named_children(&mut c).find(|x| x.kind() != "comment") else { return None };
        out.push(expression(e, r, source, &around(r), 1).unwrap_or(Value::Null));
    }
    Some(Value::Array(out))
}

/// The name of the member a field expression names: `m` of `e.m`, also of a member template `e.m<T>` / `e.template m<T>`.
pub(super) fn member_name(function: Node, source: &[u8]) -> Option<String> {
    let field = function.child_by_field_name("field")?;
    match field.kind() {
        "field_identifier" => Some(text(field, source)),
        "template_method" => field.child_by_field_name("name").filter(|n| n.kind() == "field_identifier").map(|n| text(n, source)),
        _ => None,
    }
}

/// The receiver expression of the member call `call` whose function is `function` (a `field_expression`): the tree
/// and whether the member is reached through `->`.
pub(super) fn receiver_expression(function: Node, call: Node, source: &[u8]) -> Option<(Value, bool)> {
    if function.kind() != "field_expression" || member_name(function, source).is_none() {
        return None;
    }
    let arrow = function.child_by_field_name("operator").is_some_and(|o| o.utf8_text(source) == Ok("->"));
    let argument = function.child_by_field_name("argument")?;
    let templates = template_parameters(call, source);
    let tree = expression(argument, call, source, &templates, 0)?;
    Some((tree, arrow))
}

fn expression(e: Node, at: Node, source: &[u8], templates: &Names, depth: usize) -> Option<Value> {
    if depth > DEPTH || e.has_error() {
        return None;
    }
    let next = |x: Node| expression(x, at, source, templates, depth + 1);
    match e.kind() {
        "parenthesized_expression" => {
            let mut c = e.walk();
            let inner: Vec<Node> = e.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
            let [one] = inner[..] else { return None };
            expression(one, at, source, templates, depth)
        }
        "this" => Some(json!({"k": "this"})),
        "identifier" => {
            let name = text(e, source);
            // (the macros and the names every compiler has)
            match name.as_str() {
                "__LINE__" | "__COUNTER__" => return Some(json!({"k": "type", "t": "int", "ptr": 0})),
                "__FILE__" | "__func__" | "__FUNCTION__" | "__PRETTY_FUNCTION__" | "__DATE__" | "__TIME__" => return Some(json!({"k": "type", "t": "const char*", "ptr": 0})),
                _ => {}
            }
            match lookup(&name, e, source, templates) {
                Lookup::Found(v) => Some(v),
                Lookup::Unknown => None,
                Lookup::Missing => Some(json!({"k": "member", "name": name})),
            }
        }
        "field_expression" => {
            let field = e.child_by_field_name("field").filter(|f| f.kind() == "field_identifier")?;
            let arrow = e.child_by_field_name("operator").is_some_and(|o| o.utf8_text(source) == Ok("->"));
            let inner = next(e.child_by_field_name("argument")?)?;
            Some(json!({"k": "field", "e": inner, "name": text(field, source), "arrow": arrow}))
        }
        // `(T)x`
        "cast_expression" => {
            let t = text(e.child_by_field_name("type")?, source);
            Some(json!({"k": "type", "t": t, "ptr": 0, "w": t}))
        }
        "call_expression" => {
            let f = e.child_by_field_name("function")?;
            let n = argument_count(e)?;
            // `static_cast<T>(x)`, `std::move(x)`
            // `std::make_shared<T>(…)`, `std::make_unique<T>(…)`
            if let Some((name, args)) = template_call(f, source) {
                let smart = match name.as_str() {
                    "std::make_shared" => Some("std::shared_ptr"),
                    "std::make_unique" => Some("std::unique_ptr"),
                    _ => None,
                };
                // `std::weak_ptr<T>(p)`, `QPointer<T>(p)`: a functional cast to a standard or Qt template
                let leaf = name.rsplit("::").next().unwrap_or("");
                if matches!(name.as_str(), "std::weak_ptr" | "std::shared_ptr" | "std::unique_ptr" | "std::optional" | "std::vector" | "std::span"
                    | "std::deque" | "std::list" | "std::set" | "std::map" | "std::unordered_map" | "std::unordered_set" | "std::pair" | "std::expected")
                    || matches!(leaf, "QPointer" | "QSharedPointer" | "QWeakPointer" | "QScopedPointer" | "QList" | "QVector" | "QHash" | "QMap")
                {
                    return Some(json!({"k": "type", "t": compact_type(f, source), "ptr": 0, "c": false, "ic": mentions_const(f, source), "tmp": true}));
                }
                if let Some(smart) = smart {
                    let mut c = args.walk();
                    let types: Vec<Node> = args.named_children(&mut c).collect();
                    let [t] = types[..] else { return None };
                    return Some(json!({"k": "type", "t": format!("{smart}<{}>", compact_type(t, source)), "ptr": 0, "c": false, "ic": mentions_const(t, source), "tmp": true}));
                }
            }
            if let Some(found) = explicit_result(f, e, source) {
                return Some(found);
            }
            if let Some(found) = library_call(f, e, n, source, &next) {
                return Some(found);
            }
            // `f<T>(…)`: a function whose result is written with the parameters of its template
            if let Some((name, args)) = template_call(f, source).map(|(name, args)| (aliased(&name, f, source), args)).filter(|(name, _)| viewed(name)) {
                let given = argument_expressions_at(e, source, depth + 1).unwrap_or_default();
                return Some(json!({"k": "std", "f": name, "n": n, "targs": written_arguments(args, source), "args": given}));
            }
            if let Some((name, args)) = template_call(f, source).filter(|(name, _)| !name.starts_with("std::") && !name.contains('<')) {
                let mut c = args.walk();
                let written: Vec<String> = args.named_children(&mut c).filter(|x| x.kind() != "comment").map(|x| compact_type(x, source)).collect();
                if written.iter().any(|a| a.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| templates.contains(w))) {
                    return None;
                }
                let mut v = json!({"k": "free", "f": name, "n": n, "targs": written});
                if depth < DEPTH {
                    if let Some(args) = argument_expressions_at(e, source, depth + 1) {
                        v["args"] = json!(args);
                    }
                }
                return Some(v);
            }
            let wrapper = compact_type(f, source);
            if matches!(wrapper.as_str(), "std::move" | "std::as_const") && n == 1 {
                let list = e.child_by_field_name("arguments")?;
                let inner = next(list.named_child(0)?)?;
                return Some(if wrapper == "std::as_const" { json!({"k": "const", "e": inner}) } else { inner });
            }
            match f.kind() {
                // `f(1)(2)`, `[&] {…}()`, `table[i](x)`, `(*p)(x)`: a call of a value
                "call_expression" | "lambda_expression" | "parenthesized_expression" | "subscript_expression" => {
                    Some(json!({"k": "invoke", "e": next(f)?, "n": n}))
                }
                "field_expression" => {
                    let name = member_name(f, source)?;
                    let arrow = f.child_by_field_name("operator").is_some_and(|o| o.utf8_text(source) == Ok("->"));
                    let inner = next(f.child_by_field_name("argument")?)?;
                    let mut v = json!({"k": "call", "e": inner, "name": name, "arrow": arrow, "n": n});
                    // the explicit arguments of a member template `e.m<T>(…)`
                    if let Some(list) = f.child_by_field_name("field").filter(|m| m.kind() == "template_method").and_then(|m| m.child_by_field_name("arguments")) {
                        let mut c = list.walk();
                        let written: Vec<String> = list.named_children(&mut c).filter(|x| x.kind() != "comment").map(|x| compact_type(x, source)).collect();
                        if written.iter().any(|a| templates.contains(a.split(['<', ':', '*', '&']).next().unwrap_or(""))) {
                            return None;
                        }
                        v["targs"] = json!(written);
                    }
                    if let Some(types) = argument_types(e, source) {
                        v["types"] = json!(types);
                    }
                    if depth < DEPTH {
                        if let Some(args) = argument_expressions_at(e, source, depth + 1) {
                            v["args"] = json!(args);
                        }
                    }
                    Some(v)
                }
                // a call of a local value: a `std::function`, a lambda, an object with
                // `operator()`; never the function of that name
                "identifier" if !matches!(lookup(&text(f, source), f, source, templates), Lookup::Missing) => {
                    let Lookup::Found(value) = lookup(&text(f, source), f, source, templates) else { return None };
                    Some(json!({"k": "invoke", "e": value, "n": n}))
                }
                "identifier" | "qualified_identifier" => {
                    let written = compact_type(f, source);
                    // `C(x)` with `C` a type the block declares
                    if let Some(target) = (f.kind() == "identifier").then(|| block_type(&written, f, source)).flatten() {
                        return Some(json!({"k": "type", "t": target, "ptr": 0, "c": false, "ic": false, "tmp": true}));
                    }
                    let written = (f.kind() == "identifier").then(|| block_using(&written, f, source)).flatten().unwrap_or(written);
                    // a view or a range algorithm of the library, whatever its arguments
                    let named = aliased(&written, f, source);
                    if viewed(&named) {
                        let args = argument_expressions_at(e, source, depth + 1).unwrap_or_default();
                        return Some(json!({"k": "std", "f": named, "n": n, "args": args}));
                    }
                    // `std::string(…)`, `std::string_view(…)`: a functional cast
                    if matches!(written.as_str(), "std::string" | "std::string_view" | "std::locale" | "std::filesystem::path") {
                        return Some(json!({"k": "type", "t": written, "ptr": 0}));
                    }
                    if matches!(written.as_str(), "std::to_string" | "std::format" | "fmt::format" | "fmt::to_string") {
                        return Some(json!({"k": "type", "t": "std::string", "ptr": 0}));
                    }
                    if written.starts_with("std::") && !LIBRARY_FUNCTIONS.contains(&written.as_str()) {
                        return None;
                    }
                    // `Tree<int, Leaf>::create(3)`
                    if written.contains('<') {
                        if written.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| templates.contains(w)) {
                            return None;
                        }
                        let args = if depth < DEPTH { argument_expressions_at(e, source, depth + 1) } else { None };
                        return Some(json!({"k": "scoped", "f": aliased(&text(f, source).split_whitespace().collect::<Vec<_>>().join(" "), f, source), "n": n, "args": args}));
                    }
                    let mut v = json!({"k": "free", "f": aliased(&written, f, source), "n": n});
                    if let Some(types) = argument_types(e, source) {
                        v["types"] = json!(types);
                    }
                    if depth < DEPTH {
                        if let Some(args) = argument_expressions_at(e, source, depth + 1) {
                            v["args"] = json!(args);
                        }
                    }
                    Some(v)
                }
                _ => None,
            }
        }
        // a namespace-scope variable `ns::k`
        "qualified_identifier" => {
            let written = compact_type(e, source);
            if matches!(written.as_str(), "std::cout" | "std::cerr" | "std::clog") {
                return Some(json!({"k": "type", "t": "std::ostream", "ptr": 0, "c": false, "ic": false}));
            }
            // `std::views::values`, `std::views::elements<1>`, `rv::reverse`
            if let Some((name, args)) = template_call(e, source).filter(|(name, _)| viewed(name)) {
                return Some(json!({"k": "std", "f": name, "n": 0, "targs": written_arguments(args, source), "args": []}));
            }
            let written = aliased(&written, e, source);
            if viewed(&written) {
                return Some(json!({"k": "std", "f": written, "n": 0, "args": []}));
            }
            (!written.contains('<') && !written.starts_with("std::")).then(|| json!({"k": "global", "name": written}))
        }
        // `c ? a : b`: the type both branches have (one may be `nullptr` or `T{}`)
        "conditional_expression" => {
            let a = e.child_by_field_name("consequence").and_then(|x| next(x));
            let b = e.child_by_field_name("alternative").and_then(|x| next(x));
            Some(json!({"k": "either", "a": a?, "b": b?}))
        }
        "null" | "nullptr" => Some(json!({"k": "null"})),
        // `new T(…)` / `new T{…}` (not an array new)
        "new_expression" => {
            let t = e.child_by_field_name("type")?;
            Some(json!({"k": "type", "t": compact_type(t, source), "ptr": 1, "c": mentions_const(t, source), "ic": false, "tmp": true}))
        }
        // `T{…}`
        "compound_literal_expression" => {
            let t = e.child_by_field_name("type")?;
            let written = compact_type(t, source);
            let mut found = json!({"k": "type", "t": written, "ptr": 0, "c": false, "ic": mentions_const(t, source), "tmp": true});
            if let Some(init) = e.child_by_field_name("value").and_then(|v| made_with(&written, v, at, source, templates, depth)) {
                found["init"] = init;
            }
            Some(found)
        }
        "string_literal" | "raw_string_literal" | "concatenated_string" => Some(json!({"k": "type", "t": text_type(&text(e, source)), "ptr": 0})),
        // `"x"sv`, `"x"s`
        "user_defined_literal" => match text(e, source).rsplit('"').next() {
            Some("sv") => Some(json!({"k": "type", "t": "std::string_view", "ptr": 0})),
            Some("s") => Some(json!({"k": "type", "t": "std::string", "ptr": 0})),
            // `3_v`
            _ => {
                let written = text(e, source);
                let suffix = &written[written.rfind(['"', '\'']).map_or_else(|| written.find('_'), |i| Some(i + 1))?..];
                (suffix.starts_with('_')).then(|| json!({"k": "literal", "op": format!("operator\"\"{suffix}")}))
            }
        },
        // the type of a literal argument (overloads chosen by it)
        "number_literal" => Some(json!({"k": "type", "t": number_type(&text(e, source))?, "ptr": 0})),
        "true" | "false" => Some(json!({"k": "type", "t": "bool", "ptr": 0})),
        "sizeof_expression" | "alignof_expression" => Some(json!({"k": "type", "t": "size_t", "ptr": 0})),
        "char_literal" => Some(json!({"k": "type", "t": character_type(&text(e, source)), "ptr": 0})),
        // a lambda with a written result: what its call gives
        "lambda_expression" => {
            let trailing = e.child_by_field_name("declarator").and_then(|declarator| {
                let mut c = declarator.walk();
                let found = declarator.named_children(&mut c).find(|x| x.kind() == "trailing_return_type");
                found
            });
            if let Some(trailing) = trailing {
                let written = text(trailing, source);
                return Some(json!({"k": "callable", "t": written.trim_start().strip_prefix("->")?.trim()}));
            }
            // without a written result, what its `return` statements give (a few, not nested deep)
            let returns = || {
                let returns = (depth <= 3).then(|| returned_expressions(e.child_by_field_name("body")?, 4)).flatten()?;
                let inner = templates.within(e.start_byte());
                returns.into_iter().map(|x| expression(x, x, source, &inner, depth + 1)).collect::<Option<Vec<Value>>>()
            };
            // (a lambda is one also when what it gives is not known: `transform([](auto& x) { … })`)
            Some(returns().map_or_else(|| json!({"k": "callable"}), |types| {
                let mut found = json!({"k": "callable", "returns": types});
                // the lambda whose parameters its results name
                if found.to_string().contains("\"param\"") {
                    found["l"] = json!(e.start_byte());
                }
                found
            }))
        }
        // `a + b` with an operator of the class of `a`
        "binary_expression" => {
            let operator = e.child_by_field_name("operator")?.utf8_text(source).ok()?;
            // a comparison or a logical expression
            if matches!(operator, "==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||" | "and" | "or" | "not_eq") {
                return Some(json!({"k": "type", "t": "bool", "ptr": 0}));
            }
            if !matches!(operator, "+" | "-" | "*" | "/" | "%" | "|" | "&" | "^" | "<<" | ">>") {
                return None;
            }
            // (a chain `r | a | b | c` is as deep as its longest step)
            let left = e.child_by_field_name("left")?;
            let left = if operator == "|" && chain(e) <= 24 { expression(left, at, source, templates, depth)? } else { next(left)? };
            let mut found = json!({"k": "operator", "e": left, "op": format!("operator{operator}")});
            // (both operands: of two numbers the result is a number)
            if !matches!(operator, "<<" | ">>") {
                if let Some(right) = e.child_by_field_name("right").and_then(|r| next(r)) {
                    found["r"] = right;
                }
            }
            Some(found)
        }
        "unary_expression" => {
            let operator = e.child_by_field_name("operator")?.utf8_text(source).ok()?;
            match operator {
                // `!m`, `-v`, `~c`: the operator of the operand's class or enumeration
                "!" | "not" => match next(e.child_by_field_name("argument")?) {
                    Some(inner) if inner["k"] != "type" || !matches!(inner["t"].as_str(), Some("bool" | "int")) => Some(json!({"k": "unary", "op": "operator!", "e": inner})),
                    _ => Some(json!({"k": "type", "t": "bool", "ptr": 0})),
                },
                "-" | "+" => next(e.child_by_field_name("argument")?).map(|v| {
                    if v["k"] == "type" && matches!(v["t"].as_str(), Some("int" | "double" | "float" | "long long")) { v } else { json!({"k": "unary", "op": format!("operator{operator}"), "e": v}) }
                }),
                "~" | "compl" => next(e.child_by_field_name("argument")?).map(|v| json!({"k": "unary", "op": "operator~", "e": v})),
                _ => None,
            }
        }
        "pointer_expression" => {
            let operator = e.child_by_field_name("operator")?.utf8_text(source).ok()?;
            let kind = match operator { "*" => "deref", "&" => "address", _ => return None };
            // `&Token::content`: a pointer to a member (or to a function of a namespace)
            if let Some(member) = e.child_by_field_name("argument").filter(|a| kind == "address" && a.kind() == "qualified_identifier") {
                return Some(json!({"k": "memptr", "name": compact_type(member, source)}));
            }
            next(e.child_by_field_name("argument")?).map(|inner| json!({"k": kind, "e": inner}))
        }
        // `x++`, `--x`: the operand's type
        // (`x++` is a value made there, `++x` the object)
        "update_expression" => {
            let argument = e.child_by_field_name("argument")?;
            let after = argument.start_byte() == e.start_byte();
            next(argument).map(|v| if after { json!({"k": "after", "e": v}) } else { v })
        }
        // `(a = b)`, `(a += b)`: the object assigned; `(a, b)`: the last operand; `co_await e`
        "assignment_expression" => {
            let operator = e.child_by_field_name("operator")?.utf8_text(source).ok()?.to_owned();
            next(e.child_by_field_name("left")?).map(|v| json!({"k": "assign", "op": format!("operator{operator}"), "e": v}))
        }
        "comma_expression" => next(e.child_by_field_name("right")?),
        "co_await_expression" => next(e.child_by_field_name("argument").or_else(|| e.named_child(0))?).map(|v| json!({"k": "await", "e": v})),
        "subscript_expression" => {
            let inner = next(e.child_by_field_name("argument")?)?;
            Some(json!({"k": "index", "e": inner}))
        }
        // `{&a, &b}` in a range `for`: the type of its elements
        "initializer_list" => next(e.named_child(0)?).map(|inner| json!({"k": "list", "e": inner})),
        _ => None,
    }
}

enum Lookup {
    Found(Value),
    /// declared, with a type the server cannot know
    Unknown,
    /// not declared in the caller (or its lambdas)
    Missing,
}

/// The nearest declaration of `name` visible at `at`: blocks before the site, `for`/`if`/`switch` initializers, the
/// range variable, the parameters of each lambda on the way (and its init-captures: unknown), the parameters of the
/// function definition.
fn lookup(name: &str, at: Node, source: &[u8], templates: &Names) -> Lookup {
    let mut copied = false;
    let mut found = declaration(name, at, source, templates, &mut copied);
    // a variable captured by copy is `const` inside the lambda unless it is `mutable`: its cv is
    // not the declared one
    if let (true, Lookup::Found(v)) = (copied, &mut found) {
        if v["ptr"] == 0 {
            v.as_object_mut().map(|o| { o.remove("w"); o.remove("c") });
        }
    }
    found
}

/// what the local `name` is at `at`.
pub(super) fn local_value(name: &str, at: Node, source: &[u8]) -> Option<Value> {
    match lookup(name, at, source, &Names::default()) {
        Lookup::Found(v) => Some(v),
        _ => None,
    }
}

/// Whether the lambda `x` captures `name` by reference (`[&]`, `[&name]`).
fn captured_by_reference(x: Node, name: &str, source: &[u8]) -> bool {
    let Some(list) = x.child_by_field_name("captures") else { return false };
    let written = text(list, source);
    let mut default = false;
    for item in written.trim().trim_start_matches('[').trim_end_matches(']').split(',') {
        let item: String = item.split_whitespace().collect();
        if item == "&" {
            default = true;
        } else if item == name {
            return false;
        } else if item.strip_prefix('&') == Some(name) {
            return true;
        }
    }
    default
}

fn declaration(name: &str, at: Node, source: &[u8], templates: &Names, copied: &mut bool) -> Lookup {
    let mut from = at;
    let mut p = at.parent();
    while let Some(x) = p {
        for group in block_declarations(x, from) {
            // `auto [a, b] = e;` of a pair
            if let Some((k, position)) = group.iter().rev().find_map(|k| Some((*k, binds(*k, name, source)?))) {
                let mut c = k.walk();
                let value = k.children_by_field_name("declarator", &mut c).find_map(|d| d.child_by_field_name("value"));
                return match (position, value.and_then(|v| expression(v, v, source, templates, 1))) {
                    (_, Some(e)) if group.len() == 1 => Lookup::Found(json!({"k": "component", "e": e, "at": position})),
                    _ => Lookup::Unknown,
                };
            }
            match declared_together(&group, name, source) {
                Some(Some(found)) => return declared(found, None, at, source, templates),
                Some(None) => return Lookup::Unknown,
                None => {}
            }
        }
        match x.kind() {
            "for_range_loop" => {
                if x.child_by_field_name("body").is_some_and(|b| b.id() == from.id()) {
                    // `for (auto& [k, v] : map)`: the key and the mapped value of a map's element
                    if let Some(position) = binds(x, name, source) {
                        let Some(range) = x.child_by_field_name("right") else { return Lookup::Unknown };
                        return match (position, expression(range, range, source, templates, 1)) {
                            (0 | 1, Some(e)) => Lookup::Found(json!({"k": if position == 0 { "key" } else { "mapped" }, "e": e})),
                            (_, Some(e)) => Lookup::Found(json!({"k": "component", "e": {"k": "elem", "e": e, "ptr": 0, "c": false, "r": true}, "at": position})),
                            _ => Lookup::Unknown,
                        };
                    }
                    if let Some(found) = declares(x, name, source) {
                        return declared(found, x.child_by_field_name("right"), at, source, templates);
                    }
                }
            }
            "catch_clause" => {
                if let Some(list) = x.child_by_field_name("parameters") {
                    let mut c = list.walk();
                    let params: Vec<Node> = list.named_children(&mut c).collect();
                    if let Some(found) = params.into_iter().find_map(|param| declares(param, name, source)) {
                        return declared(found, None, at, source, templates);
                    }
                }
            }
            "for_statement" | "if_statement" | "switch_statement" | "while_statement" | "condition_clause" => {
                let mut c = x.walk();
                let children: Vec<Node> = x.named_children(&mut c).filter(|k| k.end_byte() <= from.start_byte()).collect();
                for k in children.into_iter().rev() {
                    // `if (auto r = f())`, `if (auto r = f(); r)`: the declarations of the condition
                    let mut inner: Vec<Node> = vec![k];
                    if k.kind() == "condition_clause" {
                        let mut c = k.walk();
                        inner = k.named_children(&mut c).collect();
                        inner.reverse();
                    }
                    for k in inner {
                        if k.kind() == "declaration" || k.kind() == "init_statement" {
                            let decl = if k.kind() == "init_statement" { k.named_child(0).unwrap_or(k) } else { k };
                            // (`if (auto [a, b] = f(); a)`)
                            if let Some(position) = binds(decl, name, source) {
                                let mut c = decl.walk();
                                let value = decl.children_by_field_name("declarator", &mut c).find_map(|d| d.child_by_field_name("value")).or_else(|| decl.child_by_field_name("value"));
                                return match (position, value.and_then(|v| expression(v, v, source, templates, 1))) {
                                    (_, Some(e)) => Lookup::Found(json!({"k": "component", "e": e, "at": position})),
                                    _ => Lookup::Unknown,
                                };
                            }
                            if let Some((ty, pointers, reference, value)) = declares(decl, name, source) {
                                // a condition declaration holds its initializer in `value`
                                let value = value.or_else(|| decl.child_by_field_name("value"));
                                return declared((ty, pointers, reference, value), None, at, source, templates);
                            }
                        }
                    }
                }
            }
            // the captures are written, and evaluated, outside the lambda: `[x = x]` names the outer `x`
            "lambda_expression" if from.kind() != "lambda_capture_specifier" => {
                let mut captures = HashSet::new();
                init_captures(x, source, &mut captures);
                if captures.contains(name) {
                    // `[n = e]` has the type of `e`; its cv depends on `mutable`
                    let value = x.child_by_field_name("captures").and_then(|list| {
                        let mut c = list.walk();
                        let found = list.named_children(&mut c)
                            .find(|i| i.kind() == "lambda_capture_initializer" && i.child_by_field_name("left").is_some_and(|l| text(l, source) == name));
                        found.and_then(|i| i.child_by_field_name("right"))
                    });
                    return match value.and_then(|v| expression(v, v, source, templates, 1)) {
                        Some(e) => Lookup::Found(json!({"k": "auto", "e": e, "ptr": 0})),
                        None => Lookup::Unknown,
                    };
                }
                if let Some(list) = x.child_by_field_name("declarator").and_then(|d| d.child_by_field_name("parameters")) {
                    let mut c = list.walk();
                    let params: Vec<Node> = list.named_children(&mut c).filter(|p| p.kind() != "comment").collect();
                    if let Some((position, found)) = params.into_iter().enumerate().find_map(|(i, param)| Some((i, declares(param, name, source)?))) {
                        let range = algorithm_range(x, position, source);
                        // `auto& x`: what the call the lambda is given to passes
                        if range.is_none() && found.0.kind() == "placeholder_type_specifier" {
                            let (ty, pointers, reference, _) = found;
                            let passed = if templates.lambdas.contains(&x.start_byte()) {
                                Some(json!({"k": "param", "l": x.start_byte(), "at": position}))
                            } else {
                                given(x, position, source, templates)
                            };
                            return match passed {
                                Some(e) => Lookup::Found(json!({"k": "auto", "e": e, "ptr": pointers, "c": qualified_const(ty, source), "r": reference})),
                                None => Lookup::Unknown,
                            };
                        }
                        return declared(found, range, at, source, templates);
                    }
                }
                *copied |= !captured_by_reference(x, name, source);
            }
            // `requires(T t) { t.save(); }`
            "requires_expression" => {
                let mut c = x.walk();
                let list = x.named_children(&mut c).find(|k| k.kind() == "parameter_list");
                if let Some(list) = list {
                    let mut c = list.walk();
                    let params: Vec<Node> = list.named_children(&mut c).collect();
                    if let Some(found) = params.into_iter().find_map(|param| declares(param, name, source)) {
                        return declared(found, None, at, source, templates);
                    }
                }
            }
            "function_definition" => {
                let Some(list) = function_declarator(x).and_then(|d| d.child_by_field_name("parameters")) else { return Lookup::Unknown };
                let mut c = list.walk();
                let params: Vec<Node> = list.named_children(&mut c).collect();
                // (`void f(const auto& x)`: a template without a header)
                if INSTANCES.get() {
                    let found = params.iter().filter(|p| p.kind() != "comment").enumerate().find_map(|(i, param)| Some((i, declares(*param, name, source)?)));
                    if let Some((i, (ty, pointers, reference, None))) = found.filter(|(_, d)| d.0.kind() == "placeholder_type_specifier" && !text(d.0, source).contains("decltype")) {
                        let _ = reference;
                        return Lookup::Found(json!({"k": "type", "t": format!("auto#{i}"), "ptr": pointers, "c": qualified_const(ty, source), "ic": false}));
                    }
                }
                return match params.into_iter().find_map(|param| declares(param, name, source)).or_else(|| template_value(x, name, source)) {
                    Some(found) => declared(found, None, at, source, templates),
                    None => Lookup::Missing,
                };
            }
            _ => {}
        }
        from = x;
        p = x.parent();
    }
    Lookup::Unknown
}

/// `Us` of a `template <Color Us>` around the function `f`.
fn template_value<'a>(f: Node<'a>, name: &str, source: &[u8]) -> Option<super::Declared<'a>> {
    let mut p = f.parent();
    while let Some(x) = p {
        if let Some(list) = x.child_by_field_name("parameters").filter(|_| x.kind() == "template_declaration") {
            let mut c = list.walk();
            let params: Vec<Node> = list.named_children(&mut c).filter(|k| matches!(k.kind(), "parameter_declaration" | "optional_parameter_declaration")).collect();
            if let Some(found) = params.into_iter().find_map(|param| declares(param, name, source)) {
                return Some((found.0, found.1, found.2, None));
            }
        }
        p = x.parent();
    }
    None
}

/// A `const` written inside the type node itself.
fn mentions_const(ty: Node, source: &[u8]) -> bool {
    text(ty, source).split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| w == "const")
}

/// A `const` (or `constexpr`) beside the type of a declaration.
fn qualified_const(ty: Node, source: &[u8]) -> bool {
    ty.parent().is_some_and(|decl| {
        let mut c = decl.walk();
        let found = decl.children(&mut c).any(|q| q.kind() == "type_qualifier" && matches!(text(q, source).as_str(), "const" | "constexpr"));
        found
    })
}

/// The operands of a chain `a | b | c`.
fn chain(e: Node) -> usize {
    let (mut n, mut at) = (1, e);
    while let Some(left) = at.child_by_field_name("left").filter(|l| l.kind() == "binary_expression" && l.child_by_field_name("operator").is_some_and(|o| o.kind() == "|")) {
        n += 1;
        at = left;
    }
    n
}

/// A view, a view adaptor or `ranges::to` of the standard library (or of range-v3, which has the same names).
fn viewed(name: &str) -> bool {
    let name = name.trim_start_matches("::");
    ["std::views::", "std::ranges::views::", "ranges::views::", "ranges::view::"].iter().any(|p| name.strip_prefix(p).is_some_and(|leaf| !leaf.contains("::")))
        || matches!(name, "std::ranges::to" | "ranges::to")
}

/// `rv::filter` after `namespace rv = std::views;` in a block around it.
/// (and `Reader::make` after `using Reader = lib::Reader<T>;`)
pub(super) fn aliased(name: &str, at: Node, source: &[u8]) -> String {
    match name.split_once("::").filter(|(first, _)| !first.is_empty() && !first.contains('<')).and_then(|(first, rest)| Some((block_alias(first, at, source).or_else(|| block_type(first, at, source).filter(|t| !t.starts_with("decltype") && !t.contains(['*', '&'])))?, rest))) {
        Some((target, rest)) => format!("{target}::{rest}"),
        None => name.to_owned(),
    }
}

fn written_arguments(args: Node, source: &[u8]) -> Vec<String> {
    let mut c = args.walk();
    let found = args.named_children(&mut c).filter(|x| x.kind() != "comment").map(|x| compact_type(x, source)).collect();
    found
}

/// the call that is given the lambda `x`, for the server to say what it passes to the parameter `at`:
/// its name (`f`) and its arguments, or the object of a member call (`m`), and what a chain brings to it (`from`).
fn given(x: Node, at: usize, source: &[u8], templates: &Names) -> Option<Value> {
    if let Some(name) = x.parent().filter(|p| p.kind() == "init_declarator").and_then(|p| p.child_by_field_name("declarator")).filter(|d| d.kind() == "identifier") {
        if CALLED.get() >= 2 {
            return None;
        }
        CALLED.set(CALLED.get() + 1);
        let found = called_with(x, &text(name, source), at, source, templates);
        CALLED.set(CALLED.get() - 1);
        return found;
    }
    let list = x.parent().filter(|p| p.kind() == "argument_list")?;
    let call = list.parent().filter(|p| p.kind() == "call_expression")?;
    let f = call.child_by_field_name("function")?;
    let mut c = list.walk();
    let args: Vec<Node> = list.named_children(&mut c).filter(|a| a.kind() != "comment").collect();
    let position = args.iter().position(|a| a.id() == x.id())?;
    if f.kind() == "field_expression" {
        let arrow = f.child_by_field_name("operator").is_some_and(|o| o.utf8_text(source) == Ok("->"));
        let object = expression(f.child_by_field_name("argument")?, call, source, templates, 1)?;
        let others: Vec<Value> = args.iter().map(|a| if a.id() == x.id() { Value::Null } else { expression(*a, call, source, templates, 1).unwrap_or(Value::Null) }).collect();
        return Some(json!({"k": "given", "m": member_name(f, source)?, "e": object, "arrow": arrow, "arg": position, "at": at, "args": others}));
    }
    if !matches!(f.kind(), "identifier" | "qualified_identifier") {
        return None;
    }
    let written = compact_type(f, source);
    let written = (f.kind() == "identifier").then(|| block_using(&written, f, source)).flatten().unwrap_or(written);
    let others: Vec<Value> = args.iter().map(|a| if a.id() == x.id() { Value::Null } else { expression(*a, call, source, templates, 1).unwrap_or(Value::Null) }).collect();
    // `from | f(x)`, `from | f(x) | g(y)`: what is on the left of the step
    let mut step = call;
    while let Some(p) = step.parent().filter(|p| p.kind() == "parenthesized_expression") {
        step = p;
    }
    let from = step.parent().filter(|p| p.kind() == "binary_expression" && p.child_by_field_name("operator").is_some_and(|o| o.kind() == "|"))
        .and_then(|p| p.child_by_field_name("left").filter(|l| l.id() != step.id()))
        .map(|left| expression(left, left, source, templates, 1));
    let mut found = json!({"k": "given", "f": aliased(&written, f, source), "args": others, "arg": position, "at": at});
    if let Some(from) = from {
        found["from"] = from?;
    }
    Some(found)
}

/// `const auto attach = [&](auto kind) { … }; attach(bug);`: what the calls of the lambda `name` pass to the parameter `at`.
fn called_with(lambda: Node, name: &str, at: usize, source: &[u8], templates: &Names) -> Option<Value> {
    let mut block = lambda.parent()?;
    while !matches!(block.kind(), "compound_statement" | "translation_unit") {
        block = block.parent()?;
    }
    let mut found = Vec::new();
    let mut pending = vec![block];
    while let Some(x) = pending.pop() {
        if x.end_byte() <= lambda.end_byte() {
            continue;
        }
        let mut c = x.walk();
        pending.extend(x.named_children(&mut c));
        if x.kind() == "call_expression" && x.child_by_field_name("function").is_some_and(|f| f.kind() == "identifier" && text(f, source) == name) {
            let list = x.child_by_field_name("arguments")?;
            let mut c = list.walk();
            let args: Vec<Node> = list.named_children(&mut c).filter(|a| a.kind() != "comment").collect();
            // (a call in the lambda itself tells nothing more)
            if lambda.start_byte() <= x.start_byte() && x.end_byte() <= lambda.end_byte() {
                continue;
            }
            found.push(expression(*args.get(at)?, x, source, templates, 2)?);
            if found.len() > 12 {
                return None;
            }
        }
    }
    (!found.is_empty()).then(|| json!({"k": "calls", "all": found}))
}

fn declared<'a>(
    (ty, pointers, reference, value): (Node<'a>, usize, bool, Option<Node<'a>>),
    range: Option<Node<'a>>,
    at: Node<'a>,
    source: &[u8],
    templates: &Names,
) -> Lookup {
    let written = super::defined_class(ty, source).unwrap_or_else(|| compact_type(ty, source));
    // `c`, a `const` (or `constexpr`) beside the type: of the object, of the pointee with a pointer;
    // `r`, bound to the initializer (a copy otherwise); `ic`, a `const` inside the type (`std::span<const T>`)
    let constant = qualified_const(ty, source);
    // `decltype(e) x;`
    if ty.kind() == "decltype" {
        let mut c = ty.walk();
        let inner: Vec<Node> = ty.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
        if let [one] = inner[..] {
            return match (one.kind() != "auto").then(|| expression(one, at, source, templates, 1)).flatten() {
                Some(e) => Lookup::Found(json!({"k": "auto", "e": e, "ptr": pointers, "c": constant, "r": reference})),
                None => Lookup::Unknown,
            };
        }
    }
    let auto = written == "auto" || ty.kind() == "placeholder_type_specifier" || written.contains("decltype");
    if !auto {
        let first = written.split(['<', ':']).next().unwrap_or(&written);
        let written = match block_type(first, ty, source) {
            Some(target) => format!("{target}{}", &written[first.len()..]),
            None => written.clone(),
        };
        let first = written.split(['<', ':']).next().unwrap_or(&written);
        if templates.contains(first) {
            return Lookup::Unknown;
        }
        let mut found = json!({"k": "type", "t": written, "ptr": pointers, "c": constant, "ic": mentions_const(ty, source)});
        // the type with the `const` inside it
        if mentions_const(ty, source) {
            found["w"] = json!(text(ty, source).split_whitespace().collect::<Vec<_>>().join(" "));
        }
        if declares_array(ty) {
            found["arr"] = json!(true);
        }
        // `View view{a, b};`: the arguments of the class come from these
        if let Some(value) = value.filter(|v| matches!(v.kind(), "argument_list" | "initializer_list") && v.start_byte() < at.start_byte() && pointers == 0) {
            if let Some(init) = made_with(&written, value, value, source, templates, 1) {
                found["init"] = init;
            }
        }
        return Lookup::Found(found);
    }
    // the declaration's own initializer is never seen from inside it
    let source_of = |e: Node<'a>| -> Option<Node<'a>> { (e.start_byte() < at.start_byte() || e.end_byte() <= at.start_byte()).then_some(e) };
    if let Some(range) = range.and_then(source_of) {
        return match expression(range, range, source, templates, 1) {
            Some(e) => Lookup::Found(json!({"k": "elem", "e": e, "ptr": pointers, "c": constant, "r": reference})),
            None => Lookup::Unknown,
        };
    }
    let Some(value) = value.and_then(source_of) else { return Lookup::Unknown };
    // `auto x(e)` / `auto x{e}`: the one element
    let value = if matches!(value.kind(), "argument_list" | "initializer_list") {
        let mut c = value.walk();
        let inner: Vec<Node> = value.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
        let [one] = inner[..] else { return Lookup::Unknown };
        one
    } else {
        value
    };
    match expression(value, value, source, templates, 1) {
        Some(e) => Lookup::Found(json!({"k": "auto", "e": e, "ptr": pointers, "c": constant, "r": reference})),
        None => Lookup::Unknown,
    }
}

/// The expressions an object of the class `written` is made with, when the class may be a template whose arguments are not written.
fn made_with(written: &str, list: Node, at: Node, source: &[u8], templates: &Names, depth: usize) -> Option<Value> {
    if written.contains('<') || written.starts_with("std::") || written.starts_with('Q') || depth > DEPTH {
        return None;
    }
    let mut c = list.walk();
    let items: Vec<Node> = list.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
    if items.is_empty() || items.len() > 8 || items.iter().any(|x| matches!(x.kind(), "parameter_pack_expansion" | "initializer_pair")) {
        return None;
    }
    Some(items.into_iter().map(|a| expression(a, at, source, templates, depth + 1).unwrap_or(Value::Null)).collect::<Vec<_>>().into())
}

/// the range whose elements a standard algorithm gives to the parameter `position` of the lambda
/// `x`: `std::for_each(r.begin(), r.end(), [](const auto& e) {…})`, `std::ranges::sort(r, [](auto& a, auto& b) {…})`.
fn algorithm_range<'a>(x: Node<'a>, position: usize, source: &[u8]) -> Option<Node<'a>> {
    let list = x.parent().filter(|p| p.kind() == "argument_list")?;
    let call = list.parent().filter(|p| p.kind() == "call_expression")?;
    let name: String = text(call.child_by_field_name("function")?, source).split_whitespace().collect();
    let name = name.trim_start_matches("::").strip_prefix("std::")?.to_owned();
    let (ranges, name) = match name.strip_prefix("ranges::") {
        Some(rest) => (true, rest),
        None => (false, name.as_str()),
    };
    let two = matches!(name, "sort" | "stable_sort" | "max_element" | "min_element" | "is_sorted" | "unique" | "adjacent_find");
    let one = matches!(name, "for_each" | "find_if" | "find_if_not" | "any_of" | "all_of" | "none_of" | "count_if" | "remove_if" | "partition"
        | "stable_partition" | "is_partitioned" | "copy_if" | "erase_if" | "transform" | "remove_copy_if" | "find_last_if" | "partition_point");
    // `std::accumulate(b, e, 0, [](int n, const auto& x) {…})`
    let folds = matches!(name, "accumulate" | "fold_left");
    if !(two && position < 2 || one && position == 0 || folds && position == 1) {
        return None;
    }
    let mut c = list.walk();
    let args: Vec<Node> = list.named_children(&mut c).filter(|a| a.kind() != "comment").collect();
    let begin = |n: Node<'a>, names: [&str; 2]| -> Option<Node<'a>> {
        let f = n.child_by_field_name("function").filter(|_| n.kind() == "call_expression")?;
        match f.kind() {
            "field_expression" => names.contains(&text(f.child_by_field_name("field")?, source).as_str())
                .then(|| f.child_by_field_name("argument")).flatten().filter(|_| !text(f, source).contains("->")),
            _ => {
                let written = text(f, source);
                names.iter().any(|w| written == format!("std::{w}")).then(|| n.child_by_field_name("arguments")?.named_child(0)).flatten()
            }
        }
    };
    let first = *args.first()?;
    if first.id() == x.id() {
        return None;
    }
    if let (Some(from), Some(to)) = (begin(first, ["begin", "cbegin"]), args.get(1).and_then(|a| begin(*a, ["end", "cend"]))) {
        return (text(from, source) == text(to, source)).then_some(from);
    }
    // the range itself: `std::ranges::…(r, …)`, `std::erase_if(c, …)`
    // (a range algorithm may take a value, an output or a comparison before the lambda, and a projection after it)
    let after = args.iter().position(|a| a.id() == x.id())?;
    (ranges && (after == 1 || !matches!(first.kind(), "call_expression") || begin(first, ["begin", "cbegin"]).is_none()) || name == "erase_if" && after == 1).then_some(first)
}

/// the namespace a block-scope alias `namespace first = target;` declared before `at` in
/// an enclosing block of the same function names, as written.
pub(super) fn block_alias(first: &str, at: Node, source: &[u8]) -> Option<String> {
    let mut from = at;
    let mut p = at.parent();
    while let Some(x) = p {
        if matches!(x.kind(), "function_definition" | "translation_unit" | "namespace_definition") {
            return None;
        }
        if x.kind() == "compound_statement" {
            let mut c = x.walk();
            let before: Vec<Node> = x.named_children(&mut c).filter(|k| k.end_byte() <= from.start_byte()).collect();
            for k in before.into_iter().rev() {
                if k.kind() == "namespace_alias_definition" {
                    let written = text(k, source);
                    let body = written.trim().strip_prefix("namespace")?.trim().trim_end_matches(';');
                    let (alias, target) = body.split_once('=')?;
                    if alias.trim() == first {
                        let target: String = target.split_whitespace().collect();
                        return Some(target);
                    }
                }
            }
        }
        from = x;
        p = x.parent();
    }
    None
}

/// the type `name` stands for when a block around `at` declares it (`using C = util::Cell;`, `typedef X C;`)
/// before it.
pub(super) fn block_type(name: &str, at: Node, source: &[u8]) -> Option<String> {
    let mut from = at;
    let mut p = at.parent();
    while let Some(x) = p {
        if matches!(x.kind(), "translation_unit" | "namespace_definition" | "field_declaration_list") {
            return None;
        }
        if x.kind() == "compound_statement" {
            let mut c = x.walk();
            let before: Vec<Node> = x.named_children(&mut c).filter(|k| k.end_byte() <= from.start_byte()).collect();
            for k in before.into_iter().rev() {
                let (declared, target) = match k.kind() {
                    "alias_declaration" => (k.child_by_field_name("name"), k.child_by_field_name("type")),
                    "type_definition" => (k.child_by_field_name("declarator").filter(|d| d.kind() == "type_identifier"), k.child_by_field_name("type")),
                    _ => continue,
                };
                if let (Some(declared), Some(target)) = (declared, target) {
                    if text(declared, source) == name {
                        return Some(compact_type(target, source)).filter(|t| t != name);
                    }
                }
            }
        }
        from = x;
        p = x.parent();
    }
    None
}

/// what `using n::name;` in a block around `at` names.
pub(super) fn block_using(name: &str, at: Node, source: &[u8]) -> Option<String> {
    let mut from = at;
    while let Some(x) = from.parent() {
        if matches!(x.kind(), "translation_unit" | "namespace_definition" | "field_declaration_list") {
            return None;
        }
        if x.kind() == "compound_statement" {
            let mut c = x.walk();
            let found = x.named_children(&mut c).filter(|k| k.end_byte() <= from.start_byte() && k.kind() == "using_declaration").find_map(|k| {
                let written: String = text(k, source).split_whitespace().skip(1).collect();
                let written = written.trim_end_matches(';');
                (written.contains("::") && written.rsplit("::").next() == Some(name)).then(|| written.to_owned())
            });
            if found.is_some() {
                return found;
            }
        }
        from = x;
    }
    None
}

/// The position of `name` in a structured binding `[a, b, …]` the declaration `decl` declares.
fn binds(decl: Node, name: &str, source: &[u8]) -> Option<usize> {
    let mut c = decl.walk();
    let declarators: Vec<Node> = decl.children_by_field_name("declarator", &mut c).collect();
    for d in declarators {
        let mut n = d;
        // `auto& [a, b]`, `[a, b] = …`
        for _ in 0..4 {
            if n.kind() == "structured_binding_declarator" {
                let mut c = n.walk();
                let names: Vec<String> = n.named_children(&mut c).filter(|x| x.kind() == "identifier").map(|x| text(x, source)).collect();
                return names.iter().position(|x| x == name);
            }
            let mut c = n.walk();
            let Some(inner) = n.child_by_field_name("declarator").or_else(|| n.named_children(&mut c).find(|x| x.kind().ends_with("declarator"))) else { break };
            n = inner;
        }
    }
    None
}

/// `"a"`, `L"a"`, `u8"a"`, `u"a"`, `U"a"`, also raw
pub(super) fn text_type(literal: &str) -> &'static str {
    match literal.split('"').next().unwrap_or("").trim_end_matches('R') {
        "L" => "const wchar_t*",
        "u8" => "const char8_t*",
        "u" => "const char16_t*",
        "U" => "const char32_t*",
        _ => "const char*",
    }
}

/// `'a'`, `L'a'`, `u8'a'`, `u'a'`, `U'a'`
pub(super) fn character_type(literal: &str) -> &'static str {
    match literal.split('\'').next().unwrap_or("") {
        "L" => "wchar_t",
        "u8" => "char8_t",
        "u" => "char16_t",
        "U" => "char32_t",
        _ => "char",
    }
}

/// The type of a number literal: `int`, `long`, `long long`, the unsigned ones, `double`, `float`.
fn number_type(literal: &str) -> Option<&'static str> {
    let l = literal.replace('\'', "").to_ascii_lowercase();
    let hex = l.starts_with("0x");
    if !hex && (l.contains('.') || l.contains('e')) || l.ends_with('f') && !hex {
        return Some(if l.ends_with('f') { "float" } else if l.ends_with('l') { return None } else { "double" });
    }
    let digits = l.trim_end_matches(['u', 'l', 'z']);
    let suffix = &l[digits.len()..];
    // a value past `int` takes a type that depends on the platform (`long` of 32 or 64 bits): only `ll`/`ull`,
    // or `u` up to 32 bits, keep a known type
    let value = if let Some(hex) = digits.strip_prefix("0x") {
        u128::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = digits.strip_prefix("0b") {
        u128::from_str_radix(bin, 2).ok()
    } else if digits.len() > 1 && digits.starts_with('0') {
        u128::from_str_radix(&digits[1..], 8).ok()
    } else {
        digits.parse::<u128>().ok()
    }?;
    let fits = match suffix {
        "ll" | "ull" | "llu" => true,
        "u" => value <= u128::from(u32::MAX),
        _ => value <= i32::MAX as u128,
    };
    if !fits {
        return None;
    }
    Some(match suffix {
        "" => "int",
        "u" => "unsigned int",
        "l" => "long",
        "ul" | "lu" => "unsigned long",
        "ll" => "long long",
        "ull" | "llu" => "unsigned long long",
        _ => return None,
    })
}

/// The name (`std::make_shared`) and the template arguments of `name<…>` or `scope::name<…>`.
/// the functions whose result is the type written for their template argument: the casts, `std::get<T>`,
/// `std::get_if<T>`, `std::any_cast<T>`, `std::max<T>`.
fn explicit_result(f: Node, call: Node, source: &[u8]) -> Option<Value> {
    let (name, args) = template_call(f, source)?;
    let mut c = args.walk();
    let types: Vec<Node> = args.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
    let [t] = types[..] else { return None };
    let written = text(t, source);
    let address = call.child_by_field_name("arguments").and_then(|a| a.named_child(0)).is_some_and(|a| text(a, source).starts_with('&'));
    let result = match name.as_str() {
        "static_cast" | "const_cast" => return Some(json!({"k": "type", "t": written, "ptr": 0, "w": written})),
        "dynamic_cast" | "reinterpret_cast" | "qobject_cast" | "qvariant_cast" | "std::bit_cast" | "std::max" | "std::min" | "std::clamp" => written,
        "std::any_cast" if address => format!("{written}*"),
        "std::get_if" if t.kind() == "type_descriptor" => format!("{written}*"),
        "std::get" | "std::any_cast" if t.kind() == "type_descriptor" => written,
        "std::dynamic_pointer_cast" | "std::static_pointer_cast" | "std::const_pointer_cast" => format!("std::shared_ptr<{written}>"),
        _ => return None,
    };
    let pointer = result.trim_end().ends_with('*');
    let constant = mentions_const(t, source);
    let plain = result.trim_end().trim_end_matches('*').trim().trim_start_matches("const ").trim_end_matches('&').trim().to_owned();
    Some(json!({"k": "type", "t": plain, "ptr": u8::from(pointer), "c": constant && !result.starts_with("std::shared_ptr"), "ic": result.starts_with("std::shared_ptr") && constant}))
}

/// `std::next(i)`, `std::get<1>(t)`, `std::forward<T>(x)`: a function of the standard library whose result the server
/// computes from the types of its arguments (`std`), or a component by its number.
fn library_call(f: Node, call: Node, n: usize, source: &[u8], next: &dyn Fn(Node) -> Option<Value>) -> Option<Value> {
    const RESULT_OF_ARGUMENTS: [&str; 44] = ["exchange", "next", "prev", "ref", "cref", "begin", "end", "cbegin", "cend", "rbegin", "rend", "crbegin", "crend", "data", "addressof",
        "find", "find_if", "find_if_not", "max_element", "min_element", "lower_bound", "upper_bound", "partition_point", "adjacent_find", "search", "remove_if", "remove", "unique",
        "make_pair", "make_tuple", "tie", "forward_as_tuple", "make_optional", "min", "max", "clamp", "launder", "to_address", "invoke", "make_reverse_iterator", "move_if_noexcept",
        "size", "ssize", "abs"];
    let (name, explicit) = match template_call(f, source) {
        Some((name, args)) => (name, Some(args)),
        // (`using std::begin; begin(range)`)
        None if f.kind() == "identifier" => (block_using(&text(f, source), f, source)?, None),
        None if f.kind() == "qualified_identifier" => (compact_type(f, source), None),
        None => return None,
    };
    let leaf = name.strip_prefix("std::ranges::").or_else(|| name.strip_prefix("std::"))?.to_owned();
    let list = call.child_by_field_name("arguments")?;
    let mut c = list.walk();
    let args: Vec<Node> = list.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
    if let Some(explicit) = explicit {
        let mut c = explicit.walk();
        let types: Vec<Node> = explicit.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
        return match (leaf.as_str(), &types[..], &args[..]) {
            ("get" | "get_if", [index], [from]) if index.kind() == "number_literal" => {
                let at: usize = text(*index, source).parse().ok()?;
                let from = if leaf == "get_if" { json!({"k": "deref", "e": next(*from)?}) } else { next(*from)? };
                let found = json!({"k": "component", "e": from, "at": at});
                Some(if leaf == "get_if" { json!({"k": "address", "e": found}) } else { found })
            }
            ("forward", [_], [from]) => next(*from),
            _ => None,
        };
    }
    if !RESULT_OF_ARGUMENTS.contains(&leaf.as_str()) || n == 0 {
        return None;
    }
    let args: Vec<Value> = args.into_iter().map(|a| next(a).unwrap_or(Value::Null)).collect();
    (!args[0].is_null()).then(|| json!({"k": "std", "f": leaf, "n": n, "args": args}))
}

fn template_call<'a>(f: Node<'a>, source: &[u8]) -> Option<(String, Node<'a>)> {
    match f.kind() {
        "template_function" => Some((compact_type(f.child_by_field_name("name")?, source), f.child_by_field_name("arguments")?)),
        "qualified_identifier" => {
            let scope = f.child_by_field_name("scope")?;
            let name = f.child_by_field_name("name")?;
            let (inner, args) = template_call(name, source)?;
            Some((format!("{}::{inner}", compact_type(scope, source)), args))
        }
        _ => None,
    }
}

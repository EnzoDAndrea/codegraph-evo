// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the top-level definitions, the
//! bindings in evaluation order and the call sites of one R file.
//!
//! A top-level `name <- function(…)` is a Function. Every top-level binding is recorded in
//! source order (function, other value, or conditional when nested in a block or a call),
//! because package code is evaluated file after file and a site at top level sees only the
//! bindings made before it. Locals of a function follow `codetools::findFuncLocals`.

use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use serde::Serialize;
use std::collections::HashSet;
use tree_sitter::Node;

/// Calls whose arguments R does not evaluate as code.
const QUOTING: &[&str] = &["quote", "bquote", "expression", "substitute", "alist"];
/// Top-level calls that (re)bind the name given as their first argument.
const REBINDING: &[&str] = &["assign", "delayedAssign", "makeActiveBinding", "setGeneric", "setMethod", "setReplaceMethod", "setGroupGeneric"];
/// Among the locals: any name may be one.
const ANY: &str = "*";
/// Calls that evaluate one argument with the elements of the other before the variables around them: whether the code comes first.
const MASKING: &[(&str, bool)] = &[("with", false), ("within", false), ("evalq", true)];
/// Calls that change the bindings of a script at run time.
const DYNAMIC_SCOPE: &[&str] = &["source", "sys.source", "load", "attach", "assign", "delayedAssign", "makeActiveBinding"];

#[derive(Debug, Clone, Serialize)]
pub struct Function {
    pub name: String,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    pub parameters: Vec<String>,
    #[serde(skip)]
    pub complexity: Option<ComplexityMetrics>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Binding {
    pub name: String,
    /// function | value | conditional
    pub kind: &'static str,
    /// The Function of a `function` binding.
    pub function: Option<usize>,
    pub line: usize,
    pub start_byte: usize,
    /// the R6 class `X` of a binding whose value is `X$new(…)`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r6_new: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Site {
    pub name: String,
    /// `pkg` of `pkg::f` / `pkg:::f`.
    pub package: Option<String>,
    /// `::` or `:::`
    pub operator: Option<String>,
    pub line: usize,
    pub col: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub caller: Option<usize>,
    /// Inside a function literal (runs after the file has been evaluated).
    pub in_function: bool,
    /// A parameter or local of an enclosing function.
    pub local: bool,
    /// Inside `quote()`/`~` and similar (not evaluated as a call).
    pub quoted: bool,
    /// `x$f()` / `x@f()`: a function taken from an object, not a variable lookup.
    pub member: bool,
    /// the R6 method (index into `members`) whose body holds the site.
    /// the nested function (member index) a local name is bound to once in its scope
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_target: Option<usize>,
    pub owner: Option<usize>,
    /// the receiver identifier of `x$f()` (`self`, `private`, `super`, a variable).
    pub receiver: Option<String>,
    /// the receiver identifier is a parameter or local of an enclosing function.
    pub receiver_local: bool,
    /// `.subset2(B, "n")`, `B[["n"]]`, `B$n` as receiver: (B, n, subset2 | [[ | $);
    /// `receiver_local` is B's.
    pub receiver_field: Option<(String, String, &'static str)>,
    /// the receiver is `get("v")` (`receiver` = v).
    pub receiver_get: bool,
    /// any other expression receiver (call, non-literal index, nesting).
    pub receiver_expression: bool,
    /// `X` of a receiver `X$new(…)`, or of a local bound once to it
    pub receiver_new: Option<String>,
    /// the function is named, not called
    pub value: bool,
}

/// a write `E$n <- v` / `E[["n"]] <- v`: (n, `X` when v is `X$new(…)`).
#[derive(Debug, Clone, Serialize)]
pub struct FieldWrite {
    pub field: String,
    pub r6_new: Option<String>,
}

/// `X <- R6Class("X", inherit = B, …)` at top level.
#[derive(Debug, Clone, Serialize)]
pub struct R6Class {
    pub name: String,
    pub inherit: Option<String>,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    /// `portable =` of the call: Some(true) when absent or `TRUE`, Some(false) for `FALSE`,
    /// None when not a literal.
    pub portable: Option<bool>,
    /// (public | private | active, name) of the list elements that are not methods (fields,
    /// active bindings are methods of `active` but never call targets).
    pub fields: Vec<(&'static str, String)>,
    /// (name, `null` | `new:X` | `other`) of the initial values of the fields.
    pub field_values: Vec<(String, String)>,
    /// a Reference class (`setRefClass("X", methods = list(…))`), not R6: Class node with its methods
    /// (`X$m`), without the R6 call semantics.
    pub refclass: bool,
    /// a Reference class whose members or parent the call does not write
    pub open: bool,
}

/// a method of an R6 class (`public`/`private`/`active` list element) or a nested function (bound by
/// `<-` inside a function, or passed as a named argument): searchable, never a call target.
#[derive(Debug, Clone, Serialize)]
pub struct Member {
    pub name: String,
    pub qualified: String,
    /// public | private | active (R6 methods); None for nested functions
    pub r6: Option<&'static str>,
    pub class: Option<usize>,
    /// The enclosing top-level Function (index into `functions`) or member (`parent_member`).
    pub parent_function: Option<usize>,
    pub parent_member: Option<usize>,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    pub parameters: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Model {
    pub functions: Vec<Function>,
    pub bindings: Vec<Binding>,
    /// library()/require() of a literal package.
    pub libraries: Vec<String>,
    /// The file calls source()/load()/attach()/assign()…
    pub dynamic_scope: bool,
    #[serde(skip)]
    pub classes: Vec<R6Class>,
    #[serde(skip)]
    pub members: Vec<Member>,
    #[serde(skip)]
    pub sites: Vec<Site>,
    /// names a function rebinds outside its own frame (`x <<- v`, `v ->> x`) or that
    /// `assign("x", …)` binds anywhere in the file.
    #[serde(skip)]
    pub superassigned: Vec<String>,
    /// the field writes of the file, and whether it writes a field it does not name
    /// (`self[[e]] <-`, `private[[e]] <-`, `assign(…, envir = self)`, `list2env(…, envir = private)`).
    #[serde(skip)]
    pub field_writes: Vec<FieldWrite>,
    #[serde(skip)]
    pub field_dynamic: bool,
}

fn named(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|n| n.kind() != "comment").collect()
}

fn line(node: Node) -> usize {
    node.start_position().row + 1
}

fn end_line(node: Node) -> usize {
    let end = node.end_position();
    if end.column == 0 && end.row > node.start_position().row { end.row } else { end.row + 1 }
}

/// The R name of an identifier (backticks removed) or of a string.
pub fn name_of(node: Node, source: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" => {
            let text = node.utf8_text(source).ok()?;
            Some(text.strip_prefix('`').and_then(|t| t.strip_suffix('`')).unwrap_or(text).to_owned())
        }
        "string" => Some(node.child_by_field_name("content").and_then(|c| c.utf8_text(source).ok()).unwrap_or("").to_owned()),
        _ => None,
    }
}

fn operator(node: Node, source: &[u8]) -> &'static str {
    match node.child_by_field_name("operator").and_then(|o| o.utf8_text(source).ok()) {
        Some("<-") => "<-",
        Some("=") => "=",
        Some("<<-") => "<<-",
        Some("->") => "->",
        Some("->>") => "->>",
        _ => "",
    }
}

/// (target, value) of an assignment: `x <- v`, `x = v`, `x <<- v`, `v -> x`, `v ->> x`.
fn assignment<'t>(node: Node<'t>, source: &[u8]) -> Option<(&'static str, Node<'t>, Node<'t>)> {
    if node.kind() != "binary_operator" {
        return None;
    }
    let (lhs, rhs) = (node.child_by_field_name("lhs")?, node.child_by_field_name("rhs")?);
    match operator(node, source) {
        op @ ("<-" | "=" | "<<-") => Some((op, lhs, rhs)),
        op @ ("->" | "->>") => Some((op, rhs, lhs)),
        _ => None,
    }
}

/// The variable an assignment target sets: `x`, `names(x)`, `x$a`, `x[i]`, `x[[i]]` → x.
fn assigned_var(target: Node, source: &[u8]) -> Option<String> {
    match target.kind() {
        "identifier" | "string" => name_of(target, source),
        "call" => {
            let args = target.child_by_field_name("arguments")?;
            let first = named(args).into_iter().find(|a| a.kind() == "argument")?;
            assigned_var(first.child_by_field_name("value")?, source)
        }
        "extract_operator" => assigned_var(target.child_by_field_name("lhs")?, source),
        "subset" | "subset2" => assigned_var(target.child_by_field_name("function")?, source),
        "parenthesized_expression" => assigned_var(target.child_by_field_name("body")?, source),
        _ => None,
    }
}

fn is_function(node: Node) -> bool {
    node.kind() == "function_definition"
}

struct Builder<'s> {
    source: &'s [u8],
    model: Model,
    caller: Option<usize>,
    /// locals of the enclosing function literals, innermost last
    scopes: Vec<HashSet<String>>,
    /// enclosing function literals (a `local()` block is a scope, not a function)
    functions: usize,
    quoted: usize,
    /// the R6 method whose body is walked
    owner: Option<usize>,
    /// the named functions around (qualified name, member index)
    named: Vec<(String, Option<usize>)>,
    /// per entry of `scopes`, the names bound exactly once there and the nested function each
    /// is bound to (once seen)
    local_defs: Vec<(HashSet<String>, std::collections::HashMap<String, usize>)>,
    /// per entry of `scopes`, the locals bound once, to `X$new(…)`
    local_new: Vec<std::collections::HashMap<String, String>>,
    /// the call on the left of an assignment (`f(x) <- v` calls the function `f<-`)
    replaced: Option<usize>,
}

pub fn analyze(root: Node, source: &[u8]) -> Model {
    let mut b = Builder { source, model: Model::default(), caller: None, scopes: Vec::new(), functions: 0, quoted: 0, owner: None, named: Vec::new(), local_defs: Vec::new(), local_new: Vec::new(), replaced: None };
    for statement in named(root) {
        b.top_level(statement);
    }
    b.model
}

impl<'s> Builder<'s> {
    fn text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_owned()
    }

    fn top_level(&mut self, node: Node) {
        if let Some((op, target, value)) = assignment(node, self.source) {
            if let Some(name) = matches!(target.kind(), "identifier" | "string").then(|| name_of(target, self.source)).flatten() {
                let _ = op;
                if is_function(value) {
                    let index = self.function(&name, node, value);
                    self.bind(name.clone(), "function", Some(index), node);
                    let saved = self.caller.replace(index);
                    self.named.push((name, None));
                    self.walk(value);
                    self.named.pop();
                    self.caller = saved;
                    return;
                }
                if self.r6_class(&name, node, value) {
                    self.bind(name, "value", None, node);
                    return;
                }
                self.walk(value);
                self.bind(name, "value", None, node);
                self.mark_r6_new(value);
                return;
            }
        }
        self.walk(node);
    }

    /// `R6Class(…)` / `R6::R6Class(…)`: the class, its `public`/`private`/`active` methods (their sites
    /// are theirs), the other arguments walked as before.
    fn r6_class(&mut self, name: &str, statement: Node, value: Node) -> bool {
        if value.kind() != "call" {
            return false;
        }
        let Some(f) = value.child_by_field_name("function") else { return false };
        let callee = match f.kind() {
            "identifier" => name_of(f, self.source),
            "namespace_operator" if f.child_by_field_name("lhs").and_then(|l| name_of(l, self.source)).as_deref() == Some("R6") => {
                f.child_by_field_name("rhs").and_then(|r| name_of(r, self.source))
            }
            _ => None,
        };
        // `setRefClass(…)` / `methods::setRefClass(…)` is a Reference class
        let refclass = match f.kind() {
            "identifier" => name_of(f, self.source).as_deref() == Some("setRefClass"),
            "namespace_operator" => f.child_by_field_name("lhs").and_then(|l| name_of(l, self.source)).as_deref() == Some("methods")
                && f.child_by_field_name("rhs").and_then(|r| name_of(r, self.source)).as_deref() == Some("setRefClass"),
            _ => false,
        };
        if callee.as_deref() != Some("R6Class") && !refclass {
            return false;
        }
        let (callee_name, package) = if refclass { ("setRefClass", "methods") } else { ("R6Class", "R6") };
        // (the sites the call had before: `R6Class` / `R6::R6Class`, `setRefClass` / `methods::setRefClass`)
        match f.child_by_field_name("rhs").filter(|_| f.kind() == "namespace_operator") {
            Some(rhs) => {
                let op = f.child_by_field_name("operator").map(|o| self.text(o));
                self.site(callee_name.to_owned(), Some(package.to_owned()), op, rhs)
            }
            None => self.site(callee_name.to_owned(), None, None, f),
        }
        let arguments: Vec<Node> = value.child_by_field_name("arguments").map(named).unwrap_or_default().into_iter().filter(|a| a.kind() == "argument").collect();
        let arg_name = |a: Node| a.child_by_field_name("name").and_then(|n| name_of(n, self.source));
        let inherit = if refclass {
            // `contains = "Base"`
            arguments
                .iter()
                .find(|a| arg_name(**a).as_deref() == Some("contains"))
                .and_then(|a| a.child_by_field_name("value"))
                .filter(|v| v.kind() == "string")
                .and_then(|v| name_of(v, self.source))
        } else {
            arguments
                .iter()
                .find(|a| arg_name(**a).as_deref() == Some("inherit"))
                .and_then(|a| a.child_by_field_name("value"))
                .filter(|v| v.kind() == "identifier")
                .and_then(|v| name_of(v, self.source))
        };
        let member_lists: &[&str] = if refclass { &["methods"] } else { &["public", "private", "active"] };
        let header_end = arguments.iter().find(|a| arg_name(**a).is_some_and(|n| member_lists.contains(&n.as_str()))).map(|a| a.start_byte()).unwrap_or(value.end_byte());
        let signature = String::from_utf8_lossy(&self.source[statement.start_byte()..header_end]).split_whitespace().collect::<Vec<_>>().join(" ");
        // R6's default is `portable = TRUE`; only a literal is provable
        let portable = if refclass { None } else { match arguments.iter().find(|a| arg_name(**a).as_deref() == Some("portable")).and_then(|a| a.child_by_field_name("value")) {
            None => Some(true),
            Some(v) => match self.text(v).as_str() {
                "TRUE" | "T" => Some(true),
                "FALSE" | "F" => Some(false),
                _ => None,
            },
        } };
        self.model.classes.push(R6Class {
            name: name.to_owned(),
            inherit,
            line_start: line(statement),
            line_end: end_line(statement),
            signature,
            portable,
            fields: Vec::new(),
            field_values: Vec::new(),
            refclass,
            open: false,
        });
        let class = self.model.classes.len() - 1;
        if refclass {
            self.refclass_facts(name, class, &arguments);
        }
        for a in arguments {
            let kind = match arg_name(a).as_deref() {
                Some("methods") if refclass => Some("method"),
                Some("public") if !refclass => Some("public"),
                Some("private") if !refclass => Some("private"),
                Some("active") if !refclass => Some("active"),
                _ => None,
            };
            let list = a.child_by_field_name("value").filter(|v| {
                v.kind() == "call" && v.child_by_field_name("function").and_then(|f| name_of(f, self.source)).as_deref() == Some("list")
            });
            let (Some(kind), Some(list)) = (kind, list) else {
                self.walk(a);
                continue;
            };
            self.site("list".to_owned(), None, None, list.child_by_field_name("function").unwrap());
            for element in list.child_by_field_name("arguments").map(named).unwrap_or_default() {
                let method = element.child_by_field_name("name").and_then(|n| name_of(n, self.source));
                let function = element.child_by_field_name("value").filter(|v| is_function(*v));
                let (Some(method), Some(function)) = (method, function) else {
                    // a field (or a member whose value is not a function literal)
                    if let Some(field) = element.child_by_field_name("name").and_then(|n| name_of(n, self.source)) {
                        if kind != "active" {
                            // the initial value
                            let value = match element.child_by_field_name("value") {
                                Some(v) if v.kind() == "null" => "null".to_owned(),
                                Some(v) => self.r6_new_of(v).map(|x| format!("new:{x}")).unwrap_or_else(|| "other".to_owned()),
                                None => "other".to_owned(),
                            };
                            self.model.classes[class].field_values.push((field.clone(), value));
                        }
                        self.model.classes[class].fields.push((kind, field));
                    }
                    self.walk(element);
                    continue;
                };
                let qualified = format!("{name}${method}");
                let index = self.member(&method, qualified.clone(), Some(kind), Some(class), element, function);
                let saved = self.owner.replace(index);
                self.named.push((qualified, Some(index)));
                self.walk(function);
                self.named.pop();
                self.owner = saved;
            }
        }
        true
    }

    /// the fields of a Reference class; open when its name is not the one of the generator, or its
    /// parent, fields or methods are not written in the call.
    fn refclass_facts(&mut self, name: &str, class: usize, arguments: &[Node]) {
        let named_value = |wanted: &str| arguments.iter().find(|a| a.child_by_field_name("name").and_then(|n| name_of(n, self.source)).as_deref() == Some(wanted)).and_then(|a| a.child_by_field_name("value"));
        let string = |v: Node| (v.kind() == "string").then(|| name_of(v, self.source)).flatten();
        let written = named_value("Class").or_else(|| arguments.first().and_then(|a| self.positional(*a))).and_then(string);
        let mut open = written.as_deref() != Some(name) || named_value("contains").is_some_and(|v| string(v).is_none());
        let callee = |v: Node| (v.kind() == "call").then(|| v.child_by_field_name("function").and_then(|f| name_of(f, self.source))).flatten();
        open |= named_value("methods").is_some_and(|v| callee(v).as_deref() != Some("list"));
        // `setRefClass("X", list(…))`: the fields by position
        let positional: Vec<Node> = arguments.iter().filter_map(|a| self.positional(*a)).collect();
        open |= positional.len() > 2;
        let mut fields = Vec::new();
        match named_value("fields").or_else(|| positional.get(usize::from(named_value("Class").is_none())).copied()) {
            None => {}
            Some(v) if v.kind() == "string" => fields.extend(string(v)),
            Some(v) if matches!(callee(v).as_deref(), Some("list" | "c" | "character")) => {
                for a in self.arguments(v) {
                    match a.child_by_field_name("name").and_then(|n| name_of(n, self.source)).or_else(|| self.positional(a).and_then(string)) {
                        Some(field) => fields.push(field),
                        None => open = true,
                    }
                }
            }
            Some(_) => open = true,
        }
        let class = &mut self.model.classes[class];
        class.open = open;
        class.inherit = class.inherit.take().filter(|p| p != "VIRTUAL");
        class.fields.extend(fields.into_iter().map(|f| ("field", f)));
    }

    fn member(&mut self, name: &str, qualified: String, r6: Option<&'static str>, class: Option<usize>, at: Node, function: Node) -> usize {
        let body = function.child_by_field_name("body");
        let header_end = body.map(|b| b.start_byte()).unwrap_or(function.end_byte());
        let signature = String::from_utf8_lossy(&self.source[at.start_byte()..header_end]).split_whitespace().collect::<Vec<_>>().join(" ");
        let parameters = function
            .child_by_field_name("parameters")
            .map(|p| named(p).into_iter().filter_map(|x| x.child_by_field_name("name")).filter_map(|n| name_of(n, self.source).or_else(|| Some(self.text(n)))).collect())
            .unwrap_or_default();
        let parent_member = self.named.last().and_then(|(_, m)| *m);
        self.model.members.push(Member {
            name: name.to_owned(),
            qualified,
            r6,
            class,
            parent_function: if parent_member.is_none() { self.caller } else { None },
            parent_member,
            line_start: line(at),
            line_end: end_line(at),
            signature,
            parameters,
        });
        self.model.members.len() - 1
    }

    /// `name <- function…` inside a function or a block, `name = function…` as an argument.
    fn nested_function(&mut self, node: Node) -> bool {
        let (name, function, local) = if node.kind() == "argument" {
            let Some(name) = node.child_by_field_name("name").and_then(|n| name_of(n, self.source)) else { return false };
            let Some(value) = node.child_by_field_name("value").filter(|v| is_function(*v)) else { return false };
            (name, value, false)
        } else {
            let Some((op, target, value)) = assignment(node, self.source) else { return false };
            if !is_function(value) || !matches!(op, "<-" | "=" | "<<-" | "->" | "->>") || !matches!(target.kind(), "identifier" | "string") {
                return false;
            }
            let Some(name) = name_of(target, self.source) else { return false };
            let plain = matches!(op, "<-" | "=" | "->");
            (name, value, plain)
        };
        if self.quoted > 0 {
            return false;
        }
        let qualified = match self.named.last() {
            Some((outer, _)) if local => format!("{outer}${name}"),
            _ => name.clone(),
        };
        let index = self.member(&name, qualified.clone(), None, None, node, function);
        // `h <- function…` bound once in the innermost scope
        if local && node.kind() != "argument" {
            if let Some((once, defs)) = self.local_defs.last_mut() {
                if once.contains(&name) {
                    defs.insert(name.clone(), index);
                }
            }
        }
        if node.kind() != "argument" {
            // the conditional binding of a file-level block (as before)
            if self.scopes.is_empty() && self.caller.is_none() {
                if let Some((_, target, _)) = assignment(node, self.source) {
                    if let Some(v) = assigned_var(target, self.source) {
                        self.bind(v, "conditional", None, node);
                    }
                }
            }
        }
        self.named.push((qualified, Some(index)));
        // the sites in a nested function's body are its own (as for R6 methods), not the
        // enclosing top-level function's
        let saved = self.owner.replace(index);
        self.walk(function);
        self.owner = saved;
        self.named.pop();
        true
    }

    fn nested_r6(&mut self, node: Node) -> bool {
        let Some((op, target, value)) = assignment(node, self.source) else { return false };
        if !matches!(op, "<-" | "=" | "<<-" | "->" | "->>") || !matches!(target.kind(), "identifier" | "string") {
            return false;
        }
        let Some(name) = name_of(target, self.source) else { return false };
        if !self.r6_class(&name, node, value) {
            return false;
        }
        // the conditional binding of a file-level block (as before)
        if self.scopes.is_empty() && self.caller.is_none() {
            self.bind(name, "conditional", None, node);
        }
        true
    }

    fn bind(&mut self, name: String, kind: &'static str, function: Option<usize>, at: Node) {
        self.model.bindings.push(Binding { name, kind, function, line: line(at), start_byte: at.start_byte(), r6_new: None });
    }

    /// the binding just made holds `X$new(…)`.
    fn mark_r6_new(&mut self, value: Node) {
        if let (Some(class), Some(binding)) = (self.r6_new_of(value).or_else(|| self.generated(value)), self.model.bindings.last_mut()) {
            binding.r6_new = Some(class);
        }
    }

    /// `X()` of a value `X(…)`: a Reference class generator is a function too.
    fn generated(&self, value: Node) -> Option<String> {
        let f = (value.kind() == "call").then(|| value.child_by_field_name("function")).flatten().filter(|f| f.kind() == "identifier")?;
        name_of(f, self.source).map(|n| format!("{n}()"))
    }

    /// the same, with `X` no local.
    fn r6_class_new(&self, value: Node) -> Option<String> {
        self.r6_new_of(value).or_else(|| self.generated(value)).filter(|x| !self.scopes.iter().any(|s| s.contains(x.trim_end_matches("()"))))
    }

    /// `X` of a value `X$new(…)`.
    fn r6_new_of(&self, value: Node) -> Option<String> {
        (value.kind() == "call")
            .then(|| value.child_by_field_name("function"))
            .flatten()
            .filter(|f| f.kind() == "extract_operator" && f.child_by_field_name("operator").and_then(|o| o.utf8_text(self.source).ok()) == Some("$"))
            .filter(|f| f.child_by_field_name("rhs").and_then(|r| name_of(r, self.source)).as_deref() == Some("new"))
            .and_then(|f| f.child_by_field_name("lhs"))
            .filter(|l| l.kind() == "identifier")
            .and_then(|l| name_of(l, self.source))
    }

    /// The `argument` nodes of a call or index (commas left out).
    fn arguments<'t>(&self, node: Node<'t>) -> Vec<Node<'t>> {
        node.child_by_field_name("arguments").map(named).unwrap_or_default().into_iter().filter(|a| a.kind() == "argument").collect()
    }

    /// The value of a positional argument.
    fn positional<'t>(&self, argument: Node<'t>) -> Option<Node<'t>> {
        if argument.child_by_field_name("name").is_some() {
            return None;
        }
        argument.child_by_field_name("value")
    }

    /// the field a receiver or a write target names: (B, n, via) for `.subset2(B, "n")`,
    /// `B[["n"]]`, `B$n` with `B` an identifier.
    fn field_access(&self, node: Node) -> Option<(String, String, &'static str)> {
        let literal = |a: Node| self.positional(a).filter(|v| v.kind() == "string").and_then(|v| name_of(v, self.source));
        match node.kind() {
            "call" => {
                let f = node.child_by_field_name("function").filter(|f| f.kind() == "identifier")?;
                if name_of(f, self.source)? != ".subset2" || self.scopes.iter().any(|s| s.contains(".subset2")) {
                    return None;
                }
                let args = self.arguments(node);
                let [base, field] = args.as_slice() else { return None };
                let base = self.positional(*base).filter(|b| b.kind() == "identifier")?;
                Some((name_of(base, self.source)?, literal(*field)?, "subset2"))
            }
            "subset2" => {
                let base = node.child_by_field_name("function").filter(|b| b.kind() == "identifier")?;
                let args = self.arguments(node);
                let [field] = args.as_slice() else { return None };
                Some((name_of(base, self.source)?, literal(*field)?, "[["))
            }
            "extract_operator" => {
                if node.child_by_field_name("operator").and_then(|o| o.utf8_text(self.source).ok()) != Some("$") {
                    return None;
                }
                let base = node.child_by_field_name("lhs").filter(|b| b.kind() == "identifier")?;
                let field = node.child_by_field_name("rhs").filter(|r| r.kind() == "identifier")?;
                Some((name_of(base, self.source)?, name_of(field, self.source)?, "$"))
            }
            _ => None,
        }
    }

    /// `v` of `get("v")` (one positional string argument, `get` not a local).
    fn get_of(&self, node: Node) -> Option<String> {
        if node.kind() != "call" {
            return None;
        }
        let f = node.child_by_field_name("function").filter(|f| f.kind() == "identifier")?;
        if name_of(f, self.source)? != "get" || self.scopes.iter().any(|s| s.contains("get")) {
            return None;
        }
        let args = self.arguments(node);
        let [only] = args.as_slice() else { return None };
        self.positional(*only).filter(|v| v.kind() == "string").and_then(|v| name_of(v, self.source))
    }

    /// a write to a field (named, or not nameable on `self`/`private`).
    fn field_write(&mut self, node: Node) {
        let Some((op, target, value)) = assignment(node, self.source) else { return };
        if !matches!(op, "<-" | "=" | "<<-" | "->" | "->>") {
            return;
        }
        if let Some((_, field, _)) = self.field_access(target).filter(|(_, _, via)| *via != "subset2") {
            let r6_new = self.r6_new_of(value);
            self.model.field_writes.push(FieldWrite { field, r6_new });
        } else if target.kind() == "subset2" {
            // `self[[e]] <- v`: a field the resolver cannot name
            let base = target.child_by_field_name("function").filter(|b| b.kind() == "identifier").and_then(|b| name_of(b, self.source));
            if matches!(base.as_deref(), Some("self" | "private")) {
                self.model.field_dynamic = true;
            }
        }
    }

    fn superassign(&mut self, name: String) {
        if !self.model.superassigned.contains(&name) {
            self.model.superassigned.push(name);
        }
    }

    fn function(&mut self, name: &str, statement: Node, value: Node) -> usize {
        let body = value.child_by_field_name("body");
        let header_end = body.map(|b| b.start_byte()).unwrap_or(value.end_byte());
        let signature = String::from_utf8_lossy(&self.source[statement.start_byte()..header_end]).split_whitespace().collect::<Vec<_>>().join(" ");
        let parameters = value
            .child_by_field_name("parameters")
            .map(|p| named(p).into_iter().filter_map(|x| x.child_by_field_name("name")).filter_map(|n| name_of(n, self.source).or_else(|| Some(self.text(n)))).collect())
            .unwrap_or_default();
        self.model.functions.push(Function {
            name: name.to_owned(),
            line_start: line(statement),
            line_end: end_line(statement),
            signature,
            parameters,
            complexity: body.map(|b| complexity(b, self.source)),
        });
        self.model.functions.len() - 1
    }

    /// Locals of a function literal: parameters and variables assigned in its body (not in
    /// nested function literals), as `codetools::findFuncLocals`.
    fn locals(&self, function: Node) -> HashSet<String> {
        let mut out = HashSet::new();
        if let Some(parameters) = function.child_by_field_name("parameters") {
            for p in named(parameters) {
                if let Some(n) = p.child_by_field_name("name").and_then(|n| name_of(n, self.source)) {
                    out.insert(n);
                }
            }
        }
        if let Some(body) = function.child_by_field_name("body") {
            self.collect_locals(body, &mut out);
        }
        out
    }

    /// The name of the function a call names (`base::assign` too).
    fn called(&self, call: Node) -> Option<String> {
        let f = call.child_by_field_name("function")?;
        name_of(if f.kind() == "namespace_operator" { f.child_by_field_name("rhs")? } else { f }, self.source)
    }

    /// the names a call binds in the function that makes it: `assign("x", …)`, and `*` when the source does
    /// not write them (`list2env(l, environment())`, `load(file)`, `assign(name, v)`).
    fn run_time_locals(&self, call: Node, function: &str, out: &mut HashSet<String>) {
        let arguments = self.arguments(call);
        let given = |names: &[&str], at: usize| {
            let by_name = arguments.iter().find(|a| a.child_by_field_name("name").and_then(|n| name_of(n, self.source)).is_some_and(|n| names.contains(&n.as_str())));
            by_name.copied().or_else(|| arguments.iter().filter(|a| a.child_by_field_name("name").is_none()).nth(at).copied()).and_then(|a| a.child_by_field_name("value"))
        };
        let own = |v: Node| v.kind() == "call" && matches!(self.called(v).as_deref(), Some("environment" | "sys.frame")) && self.arguments(v).is_empty();
        let bound = match function {
            "assign" => match given(&["envir", "pos"], 2) {
                Some(place) if !own(place) => None,
                _ => Some(given(&["x"], 0)),
            },
            "delayedAssign" => Some(given(&["x"], 0)),
            "makeActiveBinding" => given(&["env"], 2).is_some_and(own).then(|| given(&["sym"], 0)),
            "list2env" => given(&["envir"], 1).is_some_and(own).then_some(None),
            "load" => given(&["envir"], 1).is_none_or(own).then_some(None),
            "data" | "sys.source" => given(&["envir"], usize::MAX).is_some_and(own).then_some(None),
            "source" => given(&["local"], 1).is_some_and(|v| own(v) || matches!(self.text(v).as_str(), "TRUE" | "T")).then_some(None),
            "eval" => (arguments.len() == 1 && given(&["expr"], 0).is_some_and(|v| v.kind() == "call" && matches!(self.called(v).as_deref(), Some("parse" | "str2lang" | "str2expression")))).then_some(None),
            _ => None,
        };
        if let Some(name) = bound {
            out.insert(name.filter(|n| n.kind() == "string").and_then(|n| name_of(n, self.source)).unwrap_or_else(|| ANY.to_owned()));
        }
    }

    fn collect_locals(&self, node: Node, out: &mut HashSet<String>) {
        match node.kind() {
            "function_definition" => return,
            "for_statement" => {
                if let Some(v) = node.child_by_field_name("variable").and_then(|v| name_of(v, self.source)) {
                    out.insert(v);
                }
            }
            "call" => {
                // quoted arguments are not evaluated, local() has its own environment: no
                // assignment of this function happens there
                if let Some(f) = self.called(node) {
                    if QUOTING.contains(&f.as_str()) || f == "local" {
                        return;
                    }
                    self.run_time_locals(node, &f, out);
                }
            }
            "unary_operator" | "binary_operator" if self.is_formula(node) => return,
            _ => {}
        }
        if let Some((op, target, _)) = assignment(node, self.source) {
            if matches!(op, "<-" | "=" | "->") {
                if let Some(v) = assigned_var(target, self.source) {
                    out.insert(v);
                }
            }
        }
        for child in named(node) {
            self.collect_locals(child, out);
        }
    }

    fn is_formula(&self, node: Node) -> bool {
        node.child_by_field_name("operator").and_then(|o| o.utf8_text(self.source).ok()) == Some("~")
    }

    fn walk(&mut self, node: Node) {
        if node.kind() == "binary_operator" {
            self.field_write(node);
            if let Some((_, target, _)) = assignment(node, self.source).filter(|(_, t, _)| t.kind() == "call") {
                self.replaced = Some(target.id());
            }
        }
        // `g <- f`
        if node.kind() == "binary_operator" && self.quoted == 0 {
            if let Some((op, _, value)) = assignment(node, self.source) {
                if matches!(op, "<-" | "=" | "->" | "<<-" | "->>") && value.kind() == "identifier" {
                    self.function_name(value, false);
                }
            }
        }
        // `n <- X$new(…)`, the only binding of the local `n`
        if let Some((op, target, value)) = assignment(node, self.source).filter(|_| node.kind() == "binary_operator") {
            if let (Some(name), Some(class)) = (name_of(target, self.source).filter(|_| target.kind() == "identifier" && matches!(op, "<-" | "=" | "->")), self.r6_class_new(value)) {
                if self.local_defs.last().is_some_and(|(once, _)| once.contains(&name)) {
                    if let Some(scope) = self.local_new.last_mut() {
                        scope.insert(name, class);
                    }
                }
            }
        }
        // `x <<- v` / `v ->> x` inside a function (or `local()`) rebinds an outer `x`
        if node.kind() == "binary_operator" && !self.scopes.is_empty() {
            if let Some((op, target, _)) = assignment(node, self.source) {
                if matches!(op, "<<-" | "->>") {
                    if let Some(v) = assigned_var(target, self.source) {
                        self.superassign(v);
                    }
                }
            }
        }
        match node.kind() {
            "function_definition" => {
                let locals = self.locals(node);
                let once = self.bound_once(node);
                self.scopes.push(locals);
                self.local_defs.push((once, Default::default()));
                self.local_new.push(Default::default());
                self.functions += 1;
                if let Some(parameters) = node.child_by_field_name("parameters") {
                    self.walk(parameters);
                }
                if let Some(body) = node.child_by_field_name("body") {
                    self.walk(body);
                }
                self.functions -= 1;
                self.scopes.pop();
                self.local_defs.pop();
                self.local_new.pop();
                return;
            }
            "call" => {
                self.call(node);
                return;
            }
            "unary_operator" | "binary_operator" if self.is_formula(node) => {
                self.quoted += 1;
                self.walk_children(node);
                self.quoted -= 1;
                return;
            }
            // `data %$% f(x)`
            "binary_operator" if node.child_by_field_name("operator").is_some_and(|o| self.text(o) == "%$%") => {
                if let (Some(data), Some(code)) = (node.child_by_field_name("lhs"), node.child_by_field_name("rhs")) {
                    self.walk(data);
                    self.masked(code);
                }
                return;
            }
            "argument" | "binary_operator" if self.nested_function(node) => return,
            // an R6 class made inside a function or a block (`test_that({ X <- R6Class(…) })`)
            "binary_operator" if self.quoted == 0 && self.nested_r6(node) => return,
            _ => {}
        }
        if self.scopes.is_empty() && self.caller.is_none() {
            // an assignment outside any function that is not a top-level statement: a
            // conditional binding of the file
            if let Some((op, target, value)) = assignment(node, self.source) {
                if matches!(op, "<-" | "=" | "<<-" | "->" | "->>") {
                    if let Some(v) = assigned_var(target, self.source) {
                        self.bind(v, "conditional", None, node);
                        if matches!(target.kind(), "identifier" | "string") {
                            self.mark_r6_new(value);
                        }
                    }
                }
            }
        }
        self.walk_children(node);
    }

    fn walk_children(&mut self, node: Node) {
        for child in named(node) {
            self.walk(child);
        }
    }

    fn call(&mut self, node: Node) {
        let function = node.child_by_field_name("function");
        let replaced = self.replaced == Some(node.id());
        let called = |name: String| if replaced && !name.is_empty() { format!("{name}<-") } else { name };
        let mut quoting = false;
        if let Some(f) = function {
            match f.kind() {
                "identifier" | "string" => {
                    let name = called(name_of(f, self.source).unwrap_or_default());
                    quoting = QUOTING.contains(&name.as_str());
                    if DYNAMIC_SCOPE.contains(&name.as_str()) {
                        self.model.dynamic_scope = true;
                    }
                    if matches!(name.as_str(), "library" | "require") && self.quoted == 0 {
                        if let Some(pkg) = self.first_argument(node).and_then(|a| name_of(a, self.source)) {
                            if !self.model.libraries.contains(&pkg) {
                                self.model.libraries.push(pkg);
                            }
                        }
                    }
                    // top-level assign("lit", …), delayedAssign, makeActiveBinding and the S4
                    // generics (setGeneric/setMethod turn `lit` into a generic): a binding of
                    // that name the resolver cannot follow
                    // assign("x", …) anywhere may rebind a variable of the namespace
                    // `assign(…, envir = self)`, `list2env(…, envir = private)`
                    if matches!(name.as_str(), "assign" | "delayedAssign" | "makeActiveBinding" | "list2env") {
                        let envir = self.arguments(node).into_iter().find(|a| a.child_by_field_name("name").and_then(|n| name_of(n, self.source)).as_deref() == Some("envir"));
                        if envir.and_then(|a| a.child_by_field_name("value")).filter(|v| v.kind() == "identifier").and_then(|v| name_of(v, self.source)).is_some_and(|v| v == "self" || v == "private") {
                            self.model.field_dynamic = true;
                        }
                    }
                    if matches!(name.as_str(), "assign" | "delayedAssign" | "makeActiveBinding") {
                        if let Some(target) = self.first_argument(node).filter(|a| a.kind() == "string").and_then(|a| name_of(a, self.source)) {
                            self.superassign(target);
                        }
                    }
                    if REBINDING.contains(&name.as_str()) && self.scopes.is_empty() && self.caller.is_none() {
                        if let Some(target) = self.first_argument(node).filter(|a| a.kind() == "string").and_then(|a| name_of(a, self.source)) {
                            self.bind(target, "conditional", None, node);
                        }
                    }
                    let is_local = name == "local";
                    self.site(name, None, None, f);
                    // local(expr): expr runs in a new environment whose assignments are its own
                    if is_local && self.quoted == 0 {
                        if let Some(expr) = self.first_argument(node) {
                            let mut locals = HashSet::new();
                            self.collect_locals(expr, &mut locals);
                            // `local(expr, envir = e)`: the variables of e
                            if self.arguments(node).len() > 1 {
                                locals.insert(ANY.to_owned());
                            }
                            self.scopes.push(locals);
                            self.local_defs.push(Default::default());
                            self.local_new.push(Default::default());
                            if let Some(arguments) = node.child_by_field_name("arguments") {
                                self.walk(arguments);
                            }
                            self.scopes.pop();
                            self.local_defs.pop();
                            self.local_new.pop();
                            return;
                        }
                    }
                }
                // `return(x)`: a call of the base function return()
                "return" => self.site("return".to_owned(), None, None, f),
                "extract_operator" => {
                    if let Some(lhs) = f.child_by_field_name("lhs") {
                        self.walk(lhs);
                    }
                    // `x$f()` (R's parser does not mark `x@f()` as a call)
                    let dollar = f.child_by_field_name("operator").and_then(|o| o.utf8_text(self.source).ok()) == Some("$");
                    if let Some(rhs) = f.child_by_field_name("rhs").filter(|r| dollar && r.kind() == "identifier") {
                        let name = name_of(rhs, self.source).unwrap_or_default();
                        // the receiver identifier and whether a function binds it locally
                        let lhs = f.child_by_field_name("lhs");
                        let mut receiver = lhs.filter(|l| l.kind() == "identifier").and_then(|l| name_of(l, self.source));
                        // the form of an expression receiver
                        let (mut field, mut get, mut expression) = (None, false, false);
                        if let (None, Some(lhs)) = (&receiver, lhs) {
                            if let Some(v) = self.get_of(lhs) {
                                receiver = Some(v);
                                get = true;
                            } else if let Some(access) = self.field_access(lhs) {
                                field = Some(access);
                            } else {
                                expression = true;
                            }
                        }
                        let receiver_new = match &receiver {
                            Some(r) if !get => self.scopes.iter().rposition(|s| s.contains(r)).and_then(|i| self.local_new.get(i)).and_then(|n| n.get(r).cloned()),
                            _ => lhs.and_then(|l| self.r6_class_new(l)),
                        };
                        let bound = receiver.as_ref().or(field.as_ref().map(|(b, _, _)| b));
                        let receiver_local = bound.is_some_and(|r| self.scopes.iter().any(|s| s.contains(r)));
                        let before = self.model.sites.len();
                        self.site(name, None, None, rhs);
                        if let Some(site) = (self.model.sites.len() > before).then_some(()).and(self.model.sites.last_mut()) {
                            site.member = true;
                            site.local = false;
                            site.receiver_new = receiver_new;
                            site.receiver = receiver;
                            site.receiver_local = receiver_local;
                            site.receiver_field = field;
                            site.receiver_get = get;
                            site.receiver_expression = expression;
                        }
                    }
                }
                "namespace_operator" => {
                    let package = f.child_by_field_name("lhs").and_then(|p| name_of(p, self.source));
                    let op = f.child_by_field_name("operator").map(|o| self.text(o));
                    if let Some(rhs) = f.child_by_field_name("rhs") {
                        let name = called(name_of(rhs, self.source).unwrap_or_default());
                        self.site(name, package, op, rhs);
                    }
                }
                _ => self.walk(f),
            }
        }
        self.function_arguments(node);
        let masking = self.called(node).filter(|_| self.quoted == 0).and_then(|f| MASKING.iter().find(|(name, _)| *name == f));
        if let Some((_, code_first)) = masking {
            let arguments = self.arguments(node);
            // `x |> with(f(y))` has the code alone; `evalq(f())` runs in the function itself
            let alone = arguments.len() == 1;
            for (i, argument) in arguments.into_iter().enumerate() {
                let code = if *code_first { !alone && i == 0 } else { alone || i > 0 };
                if code { self.masked(argument) } else { self.walk(argument) }
            }
            return;
        }
        if let Some(arguments) = node.child_by_field_name("arguments") {
            if quoting {
                self.quoted += 1;
            }
            self.walk(arguments);
            if quoting {
                self.quoted -= 1;
            }
        }
    }

    /// Code in which any name may be that of an element of some data.
    fn masked(&mut self, node: Node) {
        self.scopes.push(HashSet::from([ANY.to_owned()]));
        self.local_defs.push(Default::default());
        self.local_new.push(Default::default());
        self.walk(node);
        self.scopes.pop();
        self.local_defs.pop();
        self.local_new.pop();
    }

    /// the function given to a function that takes one (`lapply(xs, f)`); `do.call(f, …)` calls it.
    fn function_arguments(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("function").filter(|_| self.quoted == 0).map(|f| self.text(f)) else { return };
        let name = name.rsplit("::").next().unwrap_or("").to_owned();
        let position = match name.as_str() {
            "lapply" | "sapply" | "vapply" | "tapply" | "eapply" | "map" | "map_chr" | "map_dbl" | "map_int" | "map_lgl" | "map_df" | "walk" | "imap" | "rapply" => 1,
            "Map" | "Filter" | "Reduce" | "mapply" | "do.call" | "match.fun" | "Vectorize" | "Position" | "Find" => 0,
            "apply" | "outer" | "map2" | "sweep" | "aggregate" => 2,
            _ => return,
        };
        let arguments = self.arguments(node);
        let given = |a: &Node| a.child_by_field_name("name").and_then(|n| name_of(n, self.source));
        let by_name = arguments.iter().find(|a| given(a).is_some_and(|n| matches!(n.as_str(), "FUN" | "f" | ".f" | "what")));
        let Some(value) = by_name.copied().or_else(|| arguments.iter().filter(|a| given(a).is_none()).nth(position).copied()).and_then(|a| a.child_by_field_name("value")) else { return };
        self.function_name(value, name == "do.call");
    }

    /// `f`, `pkg::f`, and in `do.call` the text `"f"`.
    fn function_name(&mut self, value: Node, called: bool) {
        match value.kind() {
            "identifier" => {}
            "string" if called => {}
            "namespace_operator" => {
                let package = value.child_by_field_name("lhs").and_then(|p| name_of(p, self.source));
                let op = value.child_by_field_name("operator").map(|o| self.text(o));
                if let Some(rhs) = value.child_by_field_name("rhs") {
                    self.site(name_of(rhs, self.source).unwrap_or_default(), package, op, rhs);
                    self.model.sites.last_mut().into_iter().for_each(|s| s.value = !called);
                }
                return;
            }
            _ => return,
        }
        self.site(name_of(value, self.source).unwrap_or_default(), None, None, value);
        if let Some(site) = self.model.sites.last_mut() {
            site.value = !called;
        }
    }

    fn first_argument<'t>(&self, call: Node<'t>) -> Option<Node<'t>> {
        let arguments = call.child_by_field_name("arguments")?;
        let first = named(arguments).into_iter().find(|a| a.kind() == "argument" && a.child_by_field_name("name").is_none())?;
        first.child_by_field_name("value")
    }

    fn site(&mut self, name: String, package: Option<String>, operator: Option<String>, at: Node) {
        if name.is_empty() {
            return;
        }
        let local = package.is_none() && self.scopes.iter().any(|s| s.contains(&name) || s.contains(ANY));
        // the innermost scope binding the name decides
        let local_target = if local && self.quoted == 0 {
            self.scopes.iter().rposition(|s| s.contains(&name) || s.contains(ANY)).and_then(|i| self.local_defs.get(i)).and_then(|(_, d)| d.get(&name).copied())
        } else {
            None
        };
        let p = at.start_position();
        self.model.sites.push(Site {
            name,
            package,
            operator,
            line: p.row + 1,
            col: p.column,
            start_byte: at.start_byte(),
            end_byte: at.end_byte(),
            caller: self.caller,
            in_function: self.functions > 0,
            local,
            quoted: self.quoted > 0,
            member: false,
            owner: self.owner,
            receiver: None,
            receiver_local: false,
            receiver_field: None,
            receiver_get: false,
            receiver_expression: false,
            receiver_new: None,
            value: false,
            local_target,
        });
    }

    /// the names a function binds exactly once (a parameter counts as a binding), never
    /// re-bound by `<<-`/`->>` anywhere inside it, and none at all when it calls `assign`/`rm`/`remove`/`eval`/`evalq`/
    /// `sys.function`/`environment` (bindings made at run time).
    fn bound_once(&self, function: Node) -> HashSet<String> {
        let mut counts: std::collections::HashMap<String, usize> = Default::default();
        if let Some(parameters) = function.child_by_field_name("parameters") {
            for p in named(parameters) {
                if let Some(n) = p.child_by_field_name("name").and_then(|n| name_of(n, self.source)) {
                    *counts.entry(n).or_default() += 1;
                }
            }
        }
        let mut superassigned = HashSet::new();
        let mut dynamic = false;
        fn scan(b: &Builder, node: Node, nested: bool, counts: &mut std::collections::HashMap<String, usize>, sup: &mut HashSet<String>, dynamic: &mut bool) {
            if node.kind() == "call" {
                if let Some(f) = node.child_by_field_name("function").and_then(|f| name_of(f, b.source)) {
                    if matches!(f.as_str(), "assign" | "rm" | "remove" | "eval" | "evalq" | "sys.function" | "environment" | "list2env" | "attach") {
                        *dynamic = true;
                    }
                    // `delayedAssign("x", …)` binds x alone, `load(file)` any name
                    let mut bound = HashSet::new();
                    b.run_time_locals(node, &f, &mut bound);
                    for name in bound {
                        *dynamic |= name == ANY;
                        *counts.entry(name).or_default() += 2;
                    }
                }
            }
            if let Some((op, target, _)) = assignment(node, b.source) {
                if let Some(v) = assigned_var(target, b.source) {
                    if matches!(op, "<<-" | "->>") {
                        sup.insert(v);
                    } else if !nested && matches!(op, "<-" | "=" | "->") {
                        *counts.entry(v).or_default() += 1;
                    }
                }
            }
            for child in named(node) {
                scan(b, child, nested || child.kind() == "function_definition", counts, sup, dynamic);
            }
        }
        if let Some(body) = function.child_by_field_name("body") {
            scan(self, body, false, &mut counts, &mut superassigned, &mut dynamic);
        }
        if dynamic {
            return HashSet::new();
        }
        counts.into_iter().filter(|(n, c)| *c == 1 && !superassigned.contains(n)).map(|(n, _)| n).collect()
    }
}

/// Cyclomatic complexity of a function body (the rules of the previous visitor).
fn complexity(body: Node, source: &[u8]) -> ComplexityMetrics {
    fn visit(node: Node, source: &[u8], builder: &mut ComplexityBuilder) {
        match node.kind() {
            "if_statement" => {
                builder.add_branch();
                builder.enter_scope();
            }
            "for_statement" | "while_statement" | "repeat_statement" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "binary_operator" => {
                if let Some(op) = node.child(1) {
                    if matches!(op.utf8_text(source).unwrap_or(""), "&&" | "||") {
                        builder.add_logical_operator();
                    }
                }
            }
            "call" => {
                if let Some(f) = node.child_by_field_name("function") {
                    if matches!(f.utf8_text(source).unwrap_or(""), "tryCatch" | "try") {
                        builder.add_exception_handler();
                    }
                }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            visit(child, source, builder);
        }
        if matches!(node.kind(), "if_statement" | "for_statement" | "while_statement" | "repeat_statement") {
            builder.exit_scope();
        }
    }
    let mut builder = ComplexityBuilder::new();
    visit(body, source, &mut builder);
    builder.build()
}

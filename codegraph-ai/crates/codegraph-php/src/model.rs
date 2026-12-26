// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the namespaces, imports,
//! declarations and call sites of one PHP file, with names resolved as the compiler does.
//!
//! Functions and classes nested in a block, a function or a method are *conditional*: they
//! exist only once that code runs. Closures, arrow functions and anonymous classes are not
//! declarations; their sites belong to the enclosing function or method (or to the file).

use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// Language constructs written like calls (not function calls).
const CONSTRUCTS: &[&str] = &["isset", "empty", "eval", "__halt_compiler"];

/// the function called is written here and takes this argument by value: the constructor of
/// `new class ($x) { … }`, or a closure the local of `$f($x)` is given, bound to another class or not.
pub fn takes_value(call: Node, position: usize, source: &[u8]) -> bool {
    let text = |n: Node| std::str::from_utf8(&source[n.start_byte()..n.end_byte()]).unwrap_or("");
    let by_value = |function: Node| {
        let list = function.child_by_field_name("parameters").map(named).unwrap_or_default();
        list.get(position).or(list.last()).is_none_or(|p| !named(*p).iter().any(|c| c.kind() == "reference_modifier"))
    };
    match call.kind() {
        "anonymous_class" => named(call).into_iter().filter(|n| n.kind() == "declaration_list").flat_map(named).filter(|m| m.kind() == "method_declaration")
            .find(|m| m.child_by_field_name("name").is_some_and(|x| text(x).eq_ignore_ascii_case("__construct"))).is_some_and(by_value),
        "function_call_expression" => {
            let Some(variable) = call.child_by_field_name("function").filter(|f| f.kind() == "variable_name") else { return false };
            let mut top = call;
            while let Some(p) = top.parent() {
                top = p;
                if matches!(p.kind(), "function_definition" | "method_declaration" | "anonymous_function" | "arrow_function") {
                    break;
                }
            }
            let (mut closures, mut stack) = (0, vec![top]);
            while let Some(n) = stack.pop() {
                stack.extend(named(n));
                if n.kind() != "variable_name" || n == variable || text(n) != text(variable) {
                    continue;
                }
                let Some(parent) = n.parent() else { return false };
                // called again
                if parent.kind() == "function_call_expression" && parent.child_by_field_name("function") == Some(n) {
                    continue;
                }
                let value = parent.child_by_field_name("right").filter(|_| parent.kind() == "assignment_expression" && parent.child_by_field_name("left") == Some(n));
                let closure = value.and_then(|v| match v.kind() {
                    "anonymous_function" | "arrow_function" => Some(v),
                    // `Closure::bind(function …, null, C::class)`
                    "scoped_call_expression" if v.child_by_field_name("scope").is_some_and(|s| text(s).trim_start_matches('\\').eq_ignore_ascii_case("closure")) => {
                        v.child_by_field_name("arguments").and_then(|a| a.named_child(0)).and_then(|a| a.named_child(0)).filter(|c| matches!(c.kind(), "anonymous_function" | "arrow_function"))
                    }
                    _ => None,
                });
                match closure {
                    Some(c) if by_value(c) => closures += 1,
                    _ => return false,
                }
            }
            closures > 0
        }
        _ => false,
    }
}

/// the links of a chain a receiver holds, as many as `php_bindings` follows.
const MAX_RECEIVER: usize = 32;

/// type names that never denote a class.
const BUILTIN_TYPES: &[&str] = &[
    "array", "callable", "bool", "boolean", "float", "double", "int", "integer", "string", "iterable", "object", "mixed",
    "void", "null", "never", "false", "true", "resource",
];

/// calls that can (re)define local variables by name; a function using one types no local.
const SCOPE_WRITERS: &[&str] = &["extract", "parse_str", "mb_parse_str", "eval"];

#[derive(Debug, Clone, Serialize)]
pub struct Class {
    /// Fully qualified name without the leading `\`.
    pub name: String,
    /// class | interface | trait | enum
    pub kind: &'static str,
    pub parent: Option<String>,
    pub interfaces: Vec<String>,
    pub traits: Vec<String>,
    /// `insteadof`/`as` rules in a trait `use` block.
    pub trait_rules: bool,
    pub is_final: bool,
    pub is_abstract: bool,
    pub conditional: bool,
    pub line_start: usize,
    pub line_end: usize,
    /// declared (typed or promoted) properties with a class type: name without `$` -> FQN.
    pub properties: Vec<(String, String)>,
    /// the private ones among them: a subclass does not have them
    pub private_properties: Vec<String>,
    /// (element, attribute as written, class name as the compiler resolves it) of the
    /// class and its properties
    #[serde(skip)]
    pub annotations: Vec<(String, String, String)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Function {
    /// Functions: fully qualified name; methods: the method name.
    pub name: String,
    pub class: Option<usize>,
    pub visibility: &'static str,
    pub is_static: bool,
    pub is_final: bool,
    pub is_abstract: bool,
    pub conditional: bool,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    /// the declared return class (FQN, `self`/`parent` resolved) or `static`.
    pub return_type: Option<String>,
    #[serde(skip)]
    pub complexity: Option<codegraph_parser_api::ComplexityMetrics>,
    /// (element, attribute as written, resolved class name) of the function and its
    /// parameters
    #[serde(skip)]
    pub annotations: Vec<(String, String, String)>,
}

/// The class a site's `self`/`parent`/`static`/`$this` refer to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ClassScope {
    None,
    Named(usize),
    Anonymous,
}

#[derive(Debug, Clone, Serialize)]
pub struct Site {
    /// call | new | static | method | dynamic
    pub kind: &'static str,
    /// The callee as written (function name, method name, class name of `new`).
    pub text: String,
    /// call: the fully qualified candidates in lookup order (`ns\f` then the global `f`).
    pub candidates: Vec<String>,
    /// new / static: the class (fully qualified), or `self` / `parent` / `static`.
    pub class: Option<String>,
    /// method: the invocant is `$this` (outside a closure).
    pub this: bool,
    pub line: usize,
    pub col: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub caller: Option<usize>,
    pub scope: ClassScope,
    /// A `$this`/`self` inside a closure (which `bind` can move to another object/class).
    pub in_closure: bool,
    /// method: the invocant as a type expression (`class`, `this`, `prop`, `call`, `scall`)
    /// when its static type is derivable from declarations; resolved by `php_bindings`.
    pub receiver: Option<Value>,
    /// the functions the receiver's variable was given to before the call: one that takes it by
    /// reference may have changed it.
    pub passed_to: Vec<String>,
    /// `f(...)`, `$o->m(...)`, `C::m(...)`: the function is named, not called
    pub value: bool,
}

/// one name brought in by a namespace `use` (groups expanded).
#[derive(Debug, Clone, Serialize)]
pub struct Import {
    /// Fully qualified name without the leading `\`.
    pub name: String,
    /// class | function | const
    pub kind: &'static str,
    pub alias: Option<String>,
    pub line: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Model {
    pub classes: Vec<Class>,
    pub functions: Vec<Function>,
    pub imports: Vec<Import>,
    #[serde(skip)]
    pub sites: Vec<Site>,
}

fn named(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn line(node: Node) -> usize {
    node.start_position().row + 1
}

fn end_line(node: Node) -> usize {
    let end = node.end_position();
    if end.column == 0 && end.row > node.start_position().row { end.row } else { end.row + 1 }
}

#[derive(Default, Clone)]
struct Imports {
    /// lowercased alias -> fully qualified name
    classes: HashMap<String, String>,
    functions: HashMap<String, String>,
}

struct Builder<'s> {
    source: &'s [u8],
    model: Model,
    namespace: String,
    imports: Imports,
    caller: Option<usize>,
    scope: ClassScope,
    in_closure: bool,
    /// Nested in a block, function or method: declarations are conditional.
    depth: usize,
    /// the typed locals of the current function or method.
    locals: HashMap<String, Value>,
    /// (first byte, variable, callee) of the arguments of the current function that are variables.
    passed: Vec<(usize, String, String)>,
}

/// the functions of the language that take an argument by reference, and its position (`9`: every one from the second). The
/// ones that only move or remove elements of an array are left out: its elements stay of their type.
pub const BY_REFERENCE: &[(&str, usize)] = &[
    ("preg_match", 2), ("preg_match_all", 2), ("preg_replace", 4), ("preg_replace_callback", 4), ("array_push", 0), ("array_unshift", 0), ("array_splice", 0), ("array_walk", 0),
    ("array_walk_recursive", 0), ("settype", 0), ("str_replace", 3), ("str_ireplace", 3), ("similar_text", 2), ("exec", 1), ("exec", 2), ("system", 1), ("passthru", 1),
    ("parse_str", 1), ("mb_parse_str", 1), ("openssl_sign", 1), ("openssl_seal", 1), ("openssl_seal", 2), ("openssl_open", 1), ("openssl_public_encrypt", 1),
    ("openssl_private_encrypt", 1), ("openssl_public_decrypt", 1), ("openssl_private_decrypt", 1), ("openssl_pkey_export", 1), ("openssl_csr_new", 1), ("openssl_encrypt", 5),
    ("getimagesize", 1), ("fsockopen", 2), ("fsockopen", 3), ("pfsockopen", 2), ("pfsockopen", 3), ("stream_socket_client", 1), ("stream_socket_client", 2),
    ("stream_socket_server", 1), ("stream_socket_server", 2), ("stream_select", 0), ("stream_select", 1), ("stream_select", 2), ("socket_select", 0), ("socket_select", 1),
    ("socket_select", 2), ("socket_recv", 1), ("socket_recvfrom", 1), ("socket_getpeername", 1), ("socket_getsockname", 1), ("curl_multi_exec", 1), ("curl_multi_info_read", 1),
    ("is_callable", 2), ("getopt", 2), ("headers_sent", 0), ("headers_sent", 1), ("proc_open", 2), ("flock", 2), ("pcntl_wait", 0), ("pcntl_waitpid", 1), ("sscanf", 9), ("fscanf", 9),
    ("mb_convert_variables", 9), ("apcu_fetch", 1), ("apc_fetch", 1), ("msg_receive", 2), ("msg_receive", 4), ("dns_get_record", 2), ("getmxrr", 1), ("ftp_alloc", 2),
    ("oci_bind_by_name", 2), ("oci_define_by_name", 2), ("oci_fetch_all", 1), ("mysqli_stmt_bind_param", 9), ("mysqli_stmt_bind_result", 9), ("bind_param", 9), ("bindparam", 1),
    ("bind_result", 9), ("bindcolumn", 1),
];

/// what may define a local variable.
#[derive(Clone, Copy)]
enum Source<'t> {
    /// `$x = <expr>`
    Expr(Node<'t>),
    /// a parameter declared with a class type
    Typed(usize),
    /// anything else (untyped parameter, by-reference, foreach, catch, list, global, …)
    Unknown,
}

/// the writes of every local of one function body. A local is typed only when its single
/// write is a typed parameter or an assignment whose value has a derivable type.
#[derive(Default)]
struct Writes<'t> {
    writes: HashMap<String, Vec<Source<'t>>>,
    /// a dynamic variable, `extract()`, `include`…: no local is typed
    all: bool,
    params: Vec<Value>,
    cache: HashMap<String, Option<Value>>,
    visiting: HashSet<String>,
}

impl<'t> Writes<'t> {
    fn write(&mut self, name: String, source: Source<'t>) {
        self.writes.entry(name).or_default().push(source);
    }

    fn var(&mut self, b: &Builder, name: &str) -> Option<Value> {
        if self.all {
            return None;
        }
        if let Some(done) = self.cache.get(name) {
            return done.clone();
        }
        if !self.visiting.insert(name.to_owned()) {
            return None;
        }
        let found = match self.writes.get(name).map(Vec::as_slice) {
            Some([Source::Typed(i)]) => Some(self.params[*i].clone()),
            Some([Source::Expr(node)]) => {
                let node = *node;
                b.recv(node, &mut |n| self.var(b, n))
            }
            _ => None,
        };
        self.visiting.remove(name);
        self.cache.insert(name.to_owned(), found.clone());
        found
    }
}

pub fn analyze(root: Node, source: &[u8]) -> Model {
    let mut b = Builder {
        source,
        model: Model::default(),
        namespace: String::new(),
        imports: Imports::default(),
        caller: None,
        scope: ClassScope::None,
        in_closure: false,
        depth: 0,
        locals: HashMap::new(),
        passed: Vec::new(),
    };
    b.statements(root);
    b.model
}

fn qualify(namespace: &str, name: &str) -> String {
    if namespace.is_empty() { name.to_owned() } else { format!("{namespace}\\{name}") }
}

impl<'s> Builder<'s> {
    fn text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect()
    }

    /// A class name as the compiler resolves it (`self`/`parent`/`static` kept lowercased).
    fn class_name(&self, written: &str) -> String {
        let lower = written.to_ascii_lowercase();
        if matches!(lower.as_str(), "self" | "parent" | "static") {
            return lower;
        }
        if let Some(rest) = written.strip_prefix('\\') {
            return rest.to_owned();
        }
        if lower.starts_with("namespace\\") {
            return qualify(&self.namespace, &written["namespace\\".len()..]);
        }
        let (first, rest) = match written.split_once('\\') {
            Some((f, r)) => (f, Some(r)),
            None => (written, None),
        };
        match self.imports.classes.get(&first.to_ascii_lowercase()) {
            Some(target) => match rest {
                Some(r) => format!("{target}\\{r}"),
                None => target.clone(),
            },
            None => qualify(&self.namespace, written),
        }
    }

    /// The candidates of a function name in lookup order.
    fn function_candidates(&self, written: &str) -> Vec<String> {
        if let Some(rest) = written.strip_prefix('\\') {
            return vec![rest.to_owned()];
        }
        if written.to_ascii_lowercase().starts_with("namespace\\") {
            return vec![qualify(&self.namespace, &written["namespace\\".len()..])];
        }
        if written.contains('\\') {
            return vec![self.class_name(written)];
        }
        if let Some(target) = self.imports.functions.get(&written.to_ascii_lowercase()) {
            return vec![target.clone()];
        }
        if self.namespace.is_empty() {
            vec![written.to_owned()]
        } else {
            vec![qualify(&self.namespace, written), written.to_owned()]
        }
    }

    fn statements(&mut self, node: Node) {
        for child in named(node) {
            self.walk(child);
        }
    }

    fn nested(&mut self, node: Node) {
        self.depth += 1;
        self.walk(node);
        self.depth -= 1;
    }

    fn use_declaration(&mut self, node: Node) {
        let decl_type = node.child_by_field_name("type").map(|t| self.text(t));
        let prefix = named(node).into_iter().find(|n| n.kind() == "namespace_name").map(|n| self.text(n));
        let clauses: Vec<Node> = match node.child_by_field_name("body") {
            Some(group) => named(group).into_iter().filter(|n| n.kind() == "namespace_use_clause").collect(),
            None => named(node).into_iter().filter(|n| n.kind() == "namespace_use_clause").collect(),
        };
        for clause in clauses {
            let kind = clause.child_by_field_name("type").map(|t| self.text(t)).or_else(|| decl_type.clone());
            let Some(target) = named(clause).into_iter().find(|n| matches!(n.kind(), "name" | "qualified_name")) else { continue };
            let written = self.text(target);
            let written = written.trim_start_matches('\\');
            let full = match &prefix {
                Some(p) => format!("{}\\{written}", p.trim_start_matches('\\')),
                None => written.to_owned(),
            };
            let alias = clause
                .child_by_field_name("alias")
                .map(|a| self.text(a))
                .unwrap_or_else(|| full.rsplit('\\').next().unwrap_or("").to_owned())
                .to_ascii_lowercase();
            // every imported name, groups expanded
            let explicit = clause.child_by_field_name("alias").map(|a| self.text(a));
            let import_kind = match kind.as_deref() {
                Some("function") => "function",
                Some("const") => "const",
                _ => "class",
            };
            self.model.imports.push(Import { name: full.clone(), kind: import_kind, alias: explicit, line: line(clause) });
            match kind.as_deref() {
                Some("function") => {
                    self.imports.functions.insert(alias, full);
                }
                Some("const") => {}
                _ => {
                    self.imports.classes.insert(alias, full);
                }
            }
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "namespace_definition" => {
                let name = node.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default();
                match node.child_by_field_name("body") {
                    Some(body) => {
                        let outer = (std::mem::replace(&mut self.namespace, name), std::mem::take(&mut self.imports));
                        self.statements(body);
                        self.namespace = outer.0;
                        self.imports = outer.1;
                    }
                    None => {
                        self.namespace = name;
                        self.imports = Imports::default();
                    }
                }
            }
            "namespace_use_declaration" => self.use_declaration(node),
            "function_definition" => self.function(node),
            "class_declaration" | "interface_declaration" | "trait_declaration" | "enum_declaration" => self.class(node),
            "anonymous_function" | "arrow_function" => {
                let saved = std::mem::replace(&mut self.in_closure, true);
                self.depth += 1;
                self.walk_children(node);
                self.depth -= 1;
                self.in_closure = saved;
            }
            "function_call_expression" => {
                let function = node.child_by_field_name("function");
                match function {
                    Some(f) if matches!(f.kind(), "name" | "qualified_name" | "relative_name") => {
                        let written = self.text(f);
                        let lower = written.to_ascii_lowercase();
                        if f.kind() == "name" && CONSTRUCTS.contains(&lower.as_str()) {
                            // isset/empty/eval/__halt_compiler: language constructs
                        } else if f.kind() == "name" && matches!(lower.as_str(), "exit" | "die") {
                            self.exit(written, node);
                        } else {
                            let candidates = self.function_candidates(&written);
                            self.callback(&candidates, node, f);
                            self.site("call", written, candidates, None, false, f, node);
                        }
                    }
                    Some(f) => {
                        let written = self.text(f);
                        self.site("dynamic", written, Vec::new(), None, false, f, node);
                        self.walk(f);
                    }
                    None => {}
                }
                if let Some(arguments) = node.child_by_field_name("arguments") {
                    self.walk(arguments);
                }
            }
            "member_call_expression" | "nullsafe_member_call_expression" => {
                let object = node.child_by_field_name("object");
                if let Some(o) = object {
                    self.walk(o);
                }
                if let Some(name) = node.child_by_field_name("name") {
                    if let Some(braced) = self.braced_name(name) {
                        // `$o->{__FUNCTION__}()`, `$o->{'m'}()`
                        match braced {
                            Some(resolved) => self.site("method", resolved, Vec::new(), None, false, name, node),
                            None => {
                                let written = self.text(name);
                                self.site("dynamic", written, Vec::new(), None, false, name, node);
                                self.walk(name);
                            }
                        }
                    } else if name.kind() == "name" {
                        let this = object.is_some_and(|o| o.kind() == "variable_name" && self.text(o) == "$this");
                        let written = self.text(name);
                        // the static type of any other invocant, outside closures
                        let mut variables = Vec::new();
                        let receiver = match object {
                            Some(o) if !this && !self.in_closure => self.recv(o, &mut |n| {
                                variables.push(n.to_owned());
                                self.locals.get(n).cloned()
                            }),
                            _ => None,
                        };
                        let start = node.start_byte();
                        let passed_to: Vec<String> = self.passed.iter().filter(|(at, v, _)| *at < start && variables.contains(v)).map(|(_, _, c)| c.clone()).collect();
                        self.site("method", written, Vec::new(), None, this, name, node);
                        if let Some(site) = self.model.sites.last_mut() {
                            site.receiver = receiver;
                            site.passed_to = passed_to;
                        }
                    } else {
                        let written = self.text(name);
                        self.site("dynamic", written, Vec::new(), None, false, name, node);
                        self.walk(name);
                    }
                }
                if let Some(arguments) = node.child_by_field_name("arguments") {
                    self.walk(arguments);
                }
            }
            "scoped_call_expression" => {
                let scope = node.child_by_field_name("scope");
                let name = node.child_by_field_name("name");
                let static_class = scope.filter(|s| matches!(s.kind(), "relative_scope" | "name" | "qualified_name" | "relative_name"));
                if let Some(s) = scope.filter(|s| static_class != Some(*s)) {
                    self.walk(s);
                }
                if let Some(name) = name {
                    // `A::{__FUNCTION__}()`, `A::{'m'}()`
                    let braced = self.braced_name(name);
                    match static_class {
                        Some(s) if braced.is_some() => match braced.flatten() {
                            Some(resolved) => {
                                let class = self.class_name(&self.text(s));
                                self.site("static", resolved, Vec::new(), Some(class), false, name, node);
                            }
                            None => {
                                let written = self.text(name);
                                self.site("dynamic", written, Vec::new(), None, false, name, node);
                                self.walk(name);
                            }
                        },
                        Some(s) if name.kind() == "name" => {
                            let class = self.class_name(&self.text(s));
                            let written = self.text(name);
                            self.site("static", written, Vec::new(), Some(class), false, name, node);
                        }
                        _ => {
                            let written = self.text(name);
                            self.site("dynamic", written, Vec::new(), None, false, name, node);
                            self.walk(name);
                        }
                    }
                }
                if let Some(arguments) = node.child_by_field_name("arguments") {
                    self.walk(arguments);
                }
            }
            "object_creation_expression" => {
                let children = named(node);
                match children.first() {
                    Some(c) if c.kind() == "anonymous_class" => {
                        self.site("new", "class@anonymous".to_owned(), Vec::new(), Some("class@anonymous".to_owned()), false, *c, node);
                        self.anonymous_class(*c);
                    }
                    Some(c) if matches!(c.kind(), "name" | "qualified_name" | "relative_name") => {
                        let written = self.text(*c);
                        let class = self.class_name(&written);
                        self.site("new", written, Vec::new(), Some(class), false, *c, node);
                    }
                    Some(c) => {
                        let written = self.text(*c);
                        self.site("dynamic", written, Vec::new(), None, false, *c, node);
                        self.walk(*c);
                    }
                    None => {}
                }
                for c in children.iter().skip(1) {
                    self.walk(*c);
                }
            }
            "comment" | "text" | "text_interpolation" => {}
            // `exit;` / `exit(…)` and a bare `die;`: a call of exit() (PHP 8.4)
            "exit_statement" => {
                self.exit("exit".to_owned(), node);
                self.walk_children(node);
            }
            "expression_statement"
                if named(node).len() == 1
                    && named(node)[0].kind() == "name"
                    && matches!(self.text(named(node)[0]).to_ascii_lowercase().as_str(), "exit" | "die") =>
            {
                let n = named(node)[0];
                let written = self.text(n);
                self.exit(written, n);
            }
            "compound_statement" | "colon_block" if self.depth == 0 && self.caller.is_none() => {
                // a block of the file: what it declares is conditional
                self.nested_children(node);
            }
            kind if kind.ends_with("_statement") && kind != "expression_statement" && kind != "echo_statement"
                && kind != "return_statement" && self.depth == 0 =>
            {
                // if/while/for/switch/try…: declarations inside are conditional
                self.nested_children(node);
            }
            _ => self.walk_children(node),
        }
    }

    /// exit/die: the compiler builds the call when the whole expression is parsed, so the
    /// opcode carries the line where it ends.
    fn exit(&mut self, written: String, node: Node) {
        self.site("call", written, vec!["exit".to_owned()], None, false, node, node);
        if let Some(site) = self.model.sites.last_mut() {
            site.line = node.end_position().row + 1;
        }
    }

    /// `call_user_func('f', …)` / `call_user_func_array('f', …)` of the global function with a
    /// string literal naming a function: the compiler calls `f` directly.
    fn callback(&mut self, candidates: &[String], call: Node, at: Node) {
        if !matches!(candidates, [only] if matches!(only.to_ascii_lowercase().as_str(), "call_user_func" | "call_user_func_array")) {
            return;
        }
        let Some(arguments) = call.child_by_field_name("arguments") else { return };
        let Some(first) = named(arguments).into_iter().find(|a| a.kind() == "argument") else { return };
        let [literal] = named(first)[..] else { return };
        if !matches!(literal.kind(), "string" | "encapsed_string") || named(literal).iter().any(|c| c.kind() != "string_content") {
            return;
        }
        let text = String::from_utf8_lossy(&self.source[literal.start_byte()..literal.end_byte()]).to_string();
        let name = text[1..text.len().saturating_sub(1)].trim_start_matches('\\').to_owned();
        if name.is_empty() || name.contains("::") || !name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '\\') {
            return;
        }
        self.site("call", name.clone(), vec![name], None, false, at, call);
    }

    fn nested_children(&mut self, node: Node) {
        self.depth += 1;
        self.walk_children(node);
        self.depth -= 1;
    }

    fn walk_children(&mut self, node: Node) {
        for child in named(node) {
            self.walk(child);
        }
    }

    /// a method name between braces (`->{…}`, `::{…}`): `None` when not braced, else the
    /// name the compiler knows at compile time (`__FUNCTION__` / `__METHOD__` in a function or method body outside a
    /// closure, `__CLASS__` in a named class that is not a trait, a string literal without interpolation), or
    /// `Some(None)` for any other expression (a dynamic call).
    fn braced_name(&self, name: Node) -> Option<Option<String>> {
        if name.prev_sibling().is_none_or(|p| p.kind() != "{") {
            return None;
        }
        let function = self.caller.filter(|_| !self.in_closure).map(|i| &self.model.functions[i]);
        let class = match self.scope {
            ClassScope::Named(i) if self.model.classes[i].kind != "trait" => Some(self.model.classes[i].name.clone()),
            _ => None,
        };
        let resolved = match name.kind() {
            "name" => match self.text(name).to_ascii_uppercase().as_str() {
                "__FUNCTION__" => function.map(|f| f.name.clone()),
                "__METHOD__" => function.map(|f| match (&class, f.class) {
                    (Some(c), Some(_)) => format!("{c}::{}", f.name),
                    _ => f.name.clone(),
                }),
                "__CLASS__" => class,
                _ => None,
            },
            "string" | "encapsed_string" if named(name).iter().all(|c| c.kind() == "string_content") => {
                Some(named(name).iter().map(|c| self.text(*c)).collect())
            }
            _ => None,
        };
        Some(resolved)
    }

    #[allow(clippy::too_many_arguments)]
    fn site(&mut self, kind: &'static str, text: String, candidates: Vec<String>, class: Option<String>, this: bool, at: Node, _whole: Node) {
        let p = at.start_position();
        self.model.sites.push(Site {
            kind,
            text,
            candidates,
            class,
            this: this && !self.in_closure,
            line: p.row + 1,
            col: p.column,
            start_byte: at.start_byte(),
            end_byte: at.end_byte(),
            caller: self.caller,
            scope: self.scope,
            in_closure: self.in_closure,
            receiver: None,
            passed_to: Vec::new(),
            value: _whole.child_by_field_name("arguments").is_some_and(|a| named(a).iter().any(|c| c.kind() == "variadic_placeholder")),
        });
    }

    fn signature(&self, node: Node, body: Option<Node>) -> String {
        let end = body.map(|b| b.start_byte()).unwrap_or(node.end_byte());
        String::from_utf8_lossy(&self.source[node.start_byte()..end]).split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn function(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else { return };
        let body = node.child_by_field_name("body");
        let full = qualify(&self.namespace, &self.text(name));
        let saved_scope = std::mem::replace(&mut self.scope, ClassScope::None);
        let return_type = node.child_by_field_name("return_type").and_then(|t| self.declared_type(t, true));
        self.scope = saved_scope;
        self.model.functions.push(Function {
            name: full,
            class: None,
            visibility: "public",
            is_static: false,
            is_final: false,
            is_abstract: false,
            conditional: self.depth > 0,
            line_start: line(node),
            line_end: end_line(node),
            signature: self.signature(node, body),
            return_type,
            complexity: body.map(|b| crate::complexity::of_body(b, self.source)),
            annotations: self.function_attributes(node, "function"),
        });
        let index = self.model.functions.len() - 1;
        let saved = (self.caller.replace(index), std::mem::replace(&mut self.scope, ClassScope::None), std::mem::replace(&mut self.in_closure, false));
        let locals = self.locals_of(node);
        let passed = self.passed_in(node);
        let saved_passed = std::mem::replace(&mut self.passed, passed);
        let saved_locals = std::mem::replace(&mut self.locals, locals);
        if let Some(body) = body {
            self.nested(body);
        }
        self.locals = saved_locals;
        self.passed = saved_passed;
        self.caller = saved.0;
        self.scope = saved.1;
        self.in_closure = saved.2;
    }

    /// the `#[...]` attributes directly on `node`.
    fn attributes_of(&self, node: Node, element: &str) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        for list in named(node).into_iter().filter(|c| c.kind() == "attribute_list") {
            for group in named(list) {
                for attribute in named(group).into_iter().filter(|a| a.kind() == "attribute") {
                    let Some(name) = named(attribute).into_iter().find(|c| matches!(c.kind(), "name" | "qualified_name")) else { continue };
                    out.push((element.to_owned(), self.text(attribute), self.class_name(&self.text(name))));
                }
            }
        }
        out
    }

    fn class_attributes(&self, node: Node) -> Vec<(String, String, String)> {
        let mut out = self.attributes_of(node, "type");
        if let Some(body) = node.child_by_field_name("body") {
            for member in named(body).into_iter().filter(|m| m.kind() == "property_declaration") {
                for element in named(member).into_iter().filter(|e| e.kind() == "property_element") {
                    let name = named(element).into_iter().find(|v| v.kind() == "variable_name").map(|v| self.text(v)).unwrap_or_default();
                    out.extend(self.attributes_of(member, &format!("field:{}", name.trim_start_matches('$'))));
                }
            }
        }
        out
    }

    fn function_attributes(&self, node: Node, element: &str) -> Vec<(String, String, String)> {
        let mut out = self.attributes_of(node, element);
        for parameter in node.child_by_field_name("parameters").map(named).unwrap_or_default() {
            let name = parameter.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default();
            let kind = if parameter.kind() == "property_promotion_parameter" { "field" } else { "parameter" };
            out.extend(self.attributes_of(parameter, &format!("{kind}:{}", name.trim_start_matches('$'))));
        }
        out
    }

    fn modifiers(&self, node: Node) -> (bool, bool) {
        let kinds: Vec<&str> = named(node).iter().map(|n| n.kind()).collect();
        (kinds.contains(&"final_modifier"), kinds.contains(&"abstract_modifier"))
    }

    fn class(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else { return };
        let kind = match node.kind() {
            "interface_declaration" => "interface",
            "trait_declaration" => "trait",
            "enum_declaration" => "enum",
            _ => "class",
        };
        let (is_final, is_abstract) = self.modifiers(node);
        let mut parent = None;
        let mut interfaces = Vec::new();
        for child in named(node) {
            match child.kind() {
                "base_clause" => {
                    let names: Vec<String> = named(child).iter().map(|n| self.class_name(&self.text(*n))).collect();
                    if kind == "interface" {
                        interfaces.extend(names);
                    } else {
                        parent = names.into_iter().next();
                    }
                }
                "class_interface_clause" => interfaces.extend(named(child).iter().map(|n| self.class_name(&self.text(*n)))),
                _ => {}
            }
        }
        self.model.classes.push(Class {
            name: qualify(&self.namespace, &self.text(name)),
            kind,
            parent,
            interfaces,
            traits: Vec::new(),
            trait_rules: false,
            is_final: is_final || kind == "enum",
            is_abstract,
            conditional: self.depth > 0,
            line_start: line(node),
            line_end: end_line(node),
            properties: Vec::new(),
            private_properties: Vec::new(),
            annotations: self.class_attributes(node),
        });
        let index = self.model.classes.len() - 1;
        if let Some(body) = node.child_by_field_name("body") {
            self.members(body, ClassScope::Named(index));
        }
    }

    fn anonymous_class(&mut self, node: Node) {
        for child in named(node) {
            if child.kind() == "arguments" {
                self.walk(child);
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.members(body, ClassScope::Anonymous);
        }
    }

    fn members(&mut self, body: Node, scope: ClassScope) {
        for member in named(body) {
            match member.kind() {
                "use_declaration" => {
                    if let ClassScope::Named(index) = scope {
                        for child in named(member) {
                            match child.kind() {
                                "name" | "qualified_name" | "relative_name" => {
                                    let t = self.class_name(&self.text(child));
                                    self.model.classes[index].traits.push(t);
                                }
                                "use_list" => {
                                    if !named(child).is_empty() {
                                        self.model.classes[index].trait_rules = true;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                "method_declaration" => self.method(member, scope),
                // typed properties
                "property_declaration" => {
                    if let ClassScope::Named(index) = scope {
                        let saved = std::mem::replace(&mut self.scope, scope);
                        let declared = member.child_by_field_name("type").and_then(|t| self.declared_type(t, false));
                        self.scope = saved;
                        if let Some(declared) = declared {
                            for element in named(member).into_iter().filter(|n| n.kind() == "property_element") {
                                if let Some(name) = element.child_by_field_name("name") {
                                    let name = self.text(name).trim_start_matches('$').to_owned();
                                    if self.is_private(member) {
                                        self.model.classes[index].private_properties.push(name.clone());
                                    }
                                    self.model.classes[index].properties.push((name, declared.clone()));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn is_private(&self, member: Node) -> bool {
        named(member).into_iter().any(|m| m.kind() == "visibility_modifier" && self.text(m).eq_ignore_ascii_case("private"))
    }

    fn method(&mut self, node: Node, scope: ClassScope) {
        let Some(name) = node.child_by_field_name("name") else { return };
        let body = node.child_by_field_name("body");
        let saved_scope = std::mem::replace(&mut self.scope, scope);
        let saved_closure = std::mem::replace(&mut self.in_closure, false);
        match scope {
            ClassScope::Named(class) => {
                let kinds: Vec<Node> = named(node);
                let visibility = kinds
                    .iter()
                    .find(|n| n.kind() == "visibility_modifier")
                    .map(|n| match self.text(*n).to_ascii_lowercase().as_str() {
                        "private" => "private",
                        "protected" => "protected",
                        _ => "public",
                    })
                    .unwrap_or("public");
                let has = |k: &str| kinds.iter().any(|n| n.kind() == k);
                let is_interface = self.model.classes[class].kind == "interface";
                let return_type = node.child_by_field_name("return_type").and_then(|t| self.declared_type(t, true));
                // promoted constructor parameters are typed properties
                if self.text(name).eq_ignore_ascii_case("__construct") {
                    for parameter in node.child_by_field_name("parameters").map(named).unwrap_or_default() {
                        if parameter.kind() != "property_promotion_parameter" {
                            continue;
                        }
                        let declared = parameter.child_by_field_name("type").and_then(|t| self.declared_type(t, false));
                        let variable = parameter.child_by_field_name("name").filter(|n| n.kind() == "variable_name");
                        if let (Some(declared), Some(variable)) = (declared, variable) {
                            let name = self.text(variable).trim_start_matches('$').to_owned();
                            if self.is_private(parameter) {
                                self.model.classes[class].private_properties.push(name.clone());
                            }
                            self.model.classes[class].properties.push((name, declared));
                        }
                    }
                }
                self.model.functions.push(Function {
                    name: self.text(name),
                    class: Some(class),
                    visibility,
                    is_static: has("static_modifier"),
                    is_final: has("final_modifier"),
                    is_abstract: has("abstract_modifier") || is_interface || body.is_none(),
                    conditional: self.model.classes[class].conditional,
                    line_start: line(node),
                    line_end: end_line(node),
                    signature: self.signature(node, body),
                    return_type,
                    complexity: body.map(|b| crate::complexity::of_body(b, self.source)),
                    annotations: self.function_attributes(node, "method"),
                });
                let index = self.model.functions.len() - 1;
                let saved = self.caller.replace(index);
                let locals = self.locals_of(node);
                let passed = self.passed_in(node);
                let saved_passed = std::mem::replace(&mut self.passed, passed);
                let saved_locals = std::mem::replace(&mut self.locals, locals);
                if let Some(body) = body {
                    self.nested(body);
                }
                self.passed = saved_passed;
                self.locals = saved_locals;
                self.caller = saved;
            }
            // anonymous class: its methods belong to the enclosing caller (with their own locals)
            _ => {
                let saved_locals = std::mem::take(&mut self.locals);
                if let Some(body) = body {
                    self.nested(body);
                }
                self.locals = saved_locals;
            }
        }
        self.scope = saved_scope;
        self.in_closure = saved_closure;
    }

    /// the class a type declaration names (`?C` included; unions, intersections and builtin
    /// types name none), with `self`/`parent` resolved in the current class; `static` kept when allowed.
    fn declared_type(&self, node: Node, allow_static: bool) -> Option<String> {
        let node = if node.kind() == "optional_type" { named(node).into_iter().next()? } else { node };
        if node.kind() != "named_type" {
            return None;
        }
        let name = named(node).into_iter().next()?;
        let written = self.text(name);
        let lower = written.to_ascii_lowercase();
        let class = match self.scope {
            ClassScope::Named(i) if self.model.classes[i].kind != "trait" => Some(&self.model.classes[i]),
            _ => None,
        };
        match lower.as_str() {
            "self" => class.map(|c| c.name.clone()),
            "parent" => class.and_then(|c| c.parent.clone()),
            "static" => allow_static.then(|| "static".to_owned()),
            _ if BUILTIN_TYPES.contains(&lower.as_str()) => None,
            _ => Some(self.class_name(&written)),
        }
    }

    /// the static type of an expression as a type expression, when declarations determine it:
    /// `new C`, a typed local, `$this`, a typed property, a method or static call with a declared return type.
    fn recv(&self, node: Node, var: &mut dyn FnMut(&str) -> Option<Value>) -> Option<Value> {
        self.recv_in(node, var, 0)
    }

    /// every site of a chain holds the whole chain before it, and a variable the one it was given:
    /// no more of it is written than the resolver reads.
    fn recv_in(&self, node: Node, var: &mut dyn FnMut(&str) -> Option<Value>, depth: usize) -> Option<Value> {
        if depth > MAX_RECEIVER {
            return None;
        }
        let found = self.recv_one(node, var, depth)?;
        let mut long = 0;
        let mut of = &found;
        while let Some(next) = of.get("of") {
            long += 1;
            of = next;
        }
        (long <= MAX_RECEIVER).then_some(found)
    }

    fn recv_one(&self, node: Node, var: &mut dyn FnMut(&str) -> Option<Value>, depth: usize) -> Option<Value> {
        let simple_name = |n: &Node| n.kind() == "name" && n.prev_sibling().is_none_or(|p| p.kind() != "{");
        match node.kind() {
            "parenthesized_expression" => self.recv_in(named(node).into_iter().next()?, var, depth + 1),
            "variable_name" => {
                let name = self.text(node);
                if name == "$this" { Some(json!({"t": "this"})) } else { var(&name) }
            }
            "object_creation_expression" => {
                let class = named(node).into_iter().next().filter(|c| matches!(c.kind(), "name" | "qualified_name" | "relative_name"))?;
                let class = self.class_name(&self.text(class));
                // `new static`: the class of the call, not known statically
                (class != "static").then(|| json!({"t": "class", "name": class}))
            }
            "member_access_expression" | "nullsafe_member_access_expression" => {
                let name = node.child_by_field_name("name").filter(simple_name)?;
                let of = self.recv_in(node.child_by_field_name("object")?, var, depth + 1)?;
                Some(json!({"t": "prop", "of": of, "name": self.text(name)}))
            }
            "member_call_expression" | "nullsafe_member_call_expression" => {
                let name = node.child_by_field_name("name").filter(simple_name)?;
                let of = self.recv_in(node.child_by_field_name("object")?, var, depth + 1)?;
                Some(json!({"t": "call", "of": of, "name": self.text(name)}))
            }
            "scoped_call_expression" => {
                let scope = node
                    .child_by_field_name("scope")
                    .filter(|s| matches!(s.kind(), "relative_scope" | "name" | "qualified_name" | "relative_name"))?;
                let name = node.child_by_field_name("name").filter(simple_name)?;
                Some(json!({"t": "scall", "class": self.class_name(&self.text(scope)), "name": self.text(name)}))
            }
            _ => None,
        }
    }

    /// the variables a function gives to other functions.
    fn passed_in(&self, node: Node) -> Vec<(usize, String, String)> {
        let mut out = Vec::new();
        let mut stack: Vec<Node> = node.child_by_field_name("body").into_iter().collect();
        while let Some(n) = stack.pop() {
            if n.kind() == "argument" {
                let value = named(n).into_iter().last().filter(|v| v.kind() == "variable_name");
                let list = n.parent();
                let call = list.and_then(|a| a.parent());
                if let (Some(v), Some(list), Some(c)) = (value, list, call) {
                    let name = match c.kind() {
                        "object_creation_expression" => "__construct".to_owned(),
                        _ => {
                            let callee = c.child_by_field_name("name").or_else(|| c.child_by_field_name("function")).filter(|f| matches!(f.kind(), "name" | "qualified_name" | "relative_name"));
                            callee.map(|f| self.text(f).rsplit('\\').next().unwrap_or("").to_ascii_lowercase()).unwrap_or_default()
                        }
                    };
                    // a function of the language that takes it by reference, or one not named here (`$f($x)`)
                    let position = named(list).iter().position(|a| *a == n).unwrap_or(0);
                    if takes_value(c, position, self.source) {
                        stack.extend(named(n));
                        continue;
                    }
                    let library = BY_REFERENCE.iter().any(|(f, i)| *f == name && (*i == position || *i == 9 && position > 0));
                    // in a loop it may run before what is written above it
                    let mut from = n.start_byte();
                    let mut around = Some(c);
                    while let Some(a) = around.filter(|a| *a != node) {
                        if matches!(a.kind(), "while_statement" | "do_statement" | "for_statement" | "foreach_statement") {
                            from = a.start_byte();
                        }
                        around = a.parent();
                    }
                    out.push((from, self.text(v), if library { String::new() } else { name }));
                }
            }
            stack.extend(named(n));
        }
        out
    }

    /// the typed locals of a function or method (its parameters and body; closures, arrow
    /// functions and nested declarations have their own scope, but a closure `use (&$x)` writes `$x`).
    fn locals_of(&self, node: Node) -> HashMap<String, Value> {
        let mut w = Writes::default();
        for parameter in node.child_by_field_name("parameters").map(named).unwrap_or_default() {
            let Some(variable) = parameter.child_by_field_name("name") else { continue };
            if variable.kind() != "variable_name" {
                self.poison(variable, &mut w);
                continue;
            }
            let by_reference = named(parameter).iter().any(|c| c.kind() == "reference_modifier");
            let declared = match parameter.kind() {
                "simple_parameter" | "property_promotion_parameter" if !by_reference => {
                    parameter.child_by_field_name("type").and_then(|t| self.declared_type(t, false))
                }
                _ => None,
            };
            let source = match declared {
                Some(class) => {
                    w.params.push(json!({"t": "class", "name": class}));
                    Source::Typed(w.params.len() - 1)
                }
                None => Source::Unknown,
            };
            w.write(self.text(variable), source);
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.scan(body, &mut w);
        }
        let names: Vec<String> = w.writes.keys().cloned().collect();
        let mut out = HashMap::new();
        for name in names {
            if let Some(value) = w.var(self, &name) {
                out.insert(name, value);
            }
        }
        out
    }

    /// Every variable under `node` gets an unknown write.
    fn poison<'t>(&self, node: Node<'t>, w: &mut Writes<'t>) {
        if node.kind() == "variable_name" {
            w.write(self.text(node), Source::Unknown);
        } else if node.kind() == "dynamic_variable_name" {
            w.all = true;
        }
        for child in named(node) {
            self.poison(child, w);
        }
    }

    fn scan<'t>(&self, node: Node<'t>, w: &mut Writes<'t>) {
        let field = |f: &str| node.child_by_field_name(f);
        match node.kind() {
            "function_definition" | "class_declaration" | "interface_declaration" | "trait_declaration" | "enum_declaration"
            | "method_declaration" | "arrow_function" => {}
            "anonymous_function" => {
                for clause in named(node).into_iter().filter(|c| c.kind() == "anonymous_function_use_clause") {
                    for by_ref in named(clause).into_iter().filter(|c| c.kind() == "by_ref") {
                        self.poison(by_ref, w);
                    }
                }
            }
            "anonymous_class" => {
                for child in named(node).into_iter().filter(|c| c.kind() == "arguments") {
                    self.scan(child, w);
                }
            }
            "assignment_expression" => {
                match field("left") {
                    Some(left) if left.kind() == "variable_name" => match field("right") {
                        Some(right) => w.write(self.text(left), Source::Expr(right)),
                        None => w.write(self.text(left), Source::Unknown),
                    },
                    Some(left) => {
                        self.poison(left, w);
                        self.scan(left, w);
                    }
                    None => {}
                }
                if let Some(right) = field("right") {
                    self.scan(right, w);
                }
            }
            "reference_assignment_expression" | "augmented_assignment_expression" | "update_expression" | "by_ref"
            | "global_declaration" | "function_static_declaration" | "unset_statement" | "list_literal" => {
                self.poison(node, w);
                for child in named(node) {
                    self.scan(child, w);
                }
            }
            "foreach_statement" => {
                let body = field("body");
                for (i, child) in named(node).into_iter().enumerate() {
                    if i > 0 && Some(child) != body {
                        self.poison(child, w);
                    }
                    self.scan(child, w);
                }
            }
            "catch_clause" => {
                if let Some(name) = field("name") {
                    self.poison(name, w);
                }
                if let Some(body) = field("body") {
                    self.scan(body, w);
                }
            }
            "dynamic_variable_name" | "include_expression" | "include_once_expression" | "require_expression"
            | "require_once_expression" => w.all = true,
            "function_call_expression" => {
                if let Some(f) = field("function").filter(|f| matches!(f.kind(), "name" | "qualified_name")) {
                    if SCOPE_WRITERS.contains(&self.text(f).trim_start_matches('\\').to_ascii_lowercase().as_str()) {
                        w.all = true;
                    }
                }
                for child in named(node) {
                    self.scan(child, w);
                }
            }
            _ => {
                for child in named(node) {
                    self.scan(child, w);
                }
            }
        }
    }
}

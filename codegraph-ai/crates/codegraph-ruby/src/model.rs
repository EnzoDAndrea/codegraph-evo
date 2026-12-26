// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the module/class declarations,
//! methods, constant assignments and call sites of one Ruby file, with the lexical nesting
//! each site sees and the local variables that make an identifier a variable, as Ruby's
//! parser decides (an assignment earlier in the same scope; blocks see the outer scope).

use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use serde::Serialize;
use std::collections::HashSet;
use tree_sitter::Node;

/// Calls that define a method of the given name at run time.
const DYNAMIC_DEFINITIONS: &[&str] = &[
    "define_method", "define_singleton_method", "alias_method", "attr_reader", "attr_writer", "attr_accessor", "attr",
    "delegate", "def_delegator", "def_delegators", "def_instance_delegator", "def_instance_delegators", "remove_method", "undef_method",
];

#[derive(Debug, Clone, Serialize)]
pub struct Decl {
    /// The path as written (`A::B`, `::C`).
    pub path: String,
    /// class | module
    pub kind: &'static str,
    /// The declaration this one is nested in.
    pub outer: Option<usize>,
    pub superclass: Option<String>,
    pub includes: Vec<String>,
    pub extends: Vec<String>,
    pub prepends: usize,
    pub extend_self: bool,
    /// Names defined at run time in this body (define_method, alias_method, attr_*, …).
    pub dynamic: Vec<String>,
    /// Some call with a non-literal name to define_method & co.
    pub dynamic_any: bool,
    pub method_missing: bool,
    pub singleton_prepend: bool,
    /// Nested in a block or a conditional (exists only once that code runs).
    pub conditional: bool,
    /// `module_function :a, :b` names.
    pub module_function_names: Vec<String>,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Method {
    pub name: String,
    pub decl: Option<usize>,
    pub singleton: bool,
    /// defined after a bare `module_function`: also a singleton method of the module
    pub module_function: bool,
    pub conditional: bool,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    pub parameters: Vec<String>,
    #[serde(skip)]
    pub complexity: Option<ComplexityMetrics>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Constant {
    pub name: String,
    pub decl: Option<usize>,
    /// `X = A::B`: the path of the aliased constant
    pub alias: Option<String>,
    pub conditional: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Site {
    pub name: String,
    /// none | self | const | other
    pub receiver: &'static str,
    pub constant: Option<String>,
    /// innermost declaration around the site (its lexical nesting through `outer`)
    pub nesting: Option<usize>,
    /// top | instance | module_singleton | class_singleton | other
    pub context: &'static str,
    pub vcall: bool,
    /// inside a block of the current method/body (the block may run with another self)
    pub in_block: bool,
    pub line: usize,
    pub col: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub caller: Option<usize>,
}

/// `Const.prepend(M)`, `Const.singleton_class.prepend(M)`, `Const.include/extend(M)` written
/// outside the body of `Const`.
#[derive(Debug, Clone, Serialize)]
pub struct Mixin {
    /// The constant as written.
    pub target: String,
    /// prepend | include | extend | singleton (any of them on `singleton_class`) | eval | eval_singleton
    pub kind: &'static str,
    /// The declaration around the call (its lexical nesting through `outer`).
    pub decl: Option<usize>,
    /// the methods `Const.class_eval { … }`, `Const.define_method(:m)`, `def Const.m` define; `*`: not written
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
}

/// a constant passed as an argument of a call of `method`.
#[derive(Debug, Clone, Serialize)]
pub struct ConstArg {
    pub method: String,
    pub target: String,
    pub decl: Option<usize>,
}

/// a method `attr_reader/writer/accessor` (or `attr`) defines in a class body at run time.
#[derive(Debug, Clone, Serialize)]
pub struct Accessor {
    pub name: String,
    pub decl: usize,
    /// attr_reader | attr_writer | attr_accessor | attr
    pub kind: String,
    pub singleton: bool,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Model {
    #[serde(skip)]
    pub accessors: Vec<Accessor>,
    pub decls: Vec<Decl>,
    pub methods: Vec<Method>,
    pub constants: Vec<Constant>,
    pub mixins: Vec<Mixin>,
    /// `include`/`extend`/`prepend` (also through `send`, or in the text of a string given
    /// to `class_eval` & co) of a constant other than the `include M` of a class/module body: the constant may be mixed
    /// into objects the model does not see.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dynamic_mixins: Vec<Mixin>,
    /// methods that mix in one of their parameters.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mixing_methods: Vec<String>,
    /// constants passed as arguments, per method name (those passed to a mixing method are
    /// mixed in).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub const_args: Vec<ConstArg>,
    /// (path, relative)
    pub requires: Vec<(String, bool)>,
    #[serde(skip)]
    pub sites: Vec<Site>,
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

struct Scope {
    names: HashSet<String>,
    /// a block: sees the enclosing scope
    soft: bool,
}

struct Builder<'s> {
    source: &'s [u8],
    model: Model,
    decl: Option<usize>,
    caller: Option<usize>,
    context: &'static str,
    singleton_class: usize,
    /// inside `class << obj` of another object
    other_singleton: usize,
    module_function: bool,
    conditional: usize,
    /// blocks around the current position within the current method/body
    blocks: usize,
    scopes: Vec<Scope>,
}

pub fn analyze(root: Node, source: &[u8]) -> Model {
    let mut b = Builder {
        source,
        model: Model::default(),
        decl: None,
        caller: None,
        context: "top",
        singleton_class: 0,
        other_singleton: 0,
        module_function: false,
        conditional: 0,
        blocks: 0,
        scopes: vec![Scope { names: HashSet::new(), soft: false }],
    };
    b.walk(root);
    b.model
}

impl<'s> Builder<'s> {
    fn text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_owned()
    }

    fn is_local(&self, name: &str) -> bool {
        for scope in self.scopes.iter().rev() {
            if scope.names.contains(name) {
                return true;
            }
            if !scope.soft {
                return false;
            }
        }
        false
    }

    fn declare(&mut self, name: String) {
        self.scopes.last_mut().unwrap().names.insert(name);
    }

    /// Variables bound by a parameter list, an assignment target or a pattern.
    fn bind_targets(&mut self, node: Node) {
        match node.kind() {
            "identifier" => {
                let name = self.text(node);
                self.declare(name);
            }
            // a.b = …, a[i] = …, @x, $x, Const: no local variable
            "call" | "element_reference" | "instance_variable" | "class_variable" | "global_variable" | "constant" | "scope_resolution" => {}
            _ => {
                for child in named(node) {
                    // default values of optional parameters are expressions
                    if node.kind() == "optional_parameter" && Some(child) == node.child_by_field_name("value") {
                        continue;
                    }
                    if node.kind() == "keyword_parameter" && Some(child) == node.child_by_field_name("value") {
                        continue;
                    }
                    self.bind_targets(child);
                }
            }
        }
    }

    fn parameters(&mut self, node: Option<Node>) {
        let Some(params) = node else { return };
        // names first (a later default may refer to an earlier parameter), then defaults
        for p in named(params) {
            if let Some(name) = p.child_by_field_name("name") {
                let n = self.text(name);
                self.declare(n);
            } else if p.kind() == "identifier" {
                let n = self.text(p);
                self.declare(n);
            } else if p.kind() == "destructured_parameter" {
                self.bind_targets(p);
            }
            if let Some(value) = p.child_by_field_name("value") {
                self.walk(value);
            }
        }
    }

    fn with_scope(&mut self, soft: bool, f: impl FnOnce(&mut Self)) {
        self.scopes.push(Scope { names: HashSet::new(), soft });
        f(self);
        self.scopes.pop();
    }

    fn site(&mut self, name: String, receiver: &'static str, constant: Option<String>, vcall: bool, at: Node) {
        let p = at.start_position();
        self.model.sites.push(Site {
            name,
            receiver,
            constant,
            nesting: self.decl,
            context: self.context,
            vcall,
            in_block: self.blocks > 0,
            line: p.row + 1,
            col: p.column,
            start_byte: at.start_byte(),
            end_byte: at.end_byte(),
            caller: self.caller,
        });
    }

    fn symbol_name(&self, node: Node) -> Option<String> {
        match node.kind() {
            "simple_symbol" => Some(self.text(node).trim_start_matches(':').to_owned()),
            "string" => Some(self.text(node).trim_matches(|c| c == '"' || c == '\'').to_owned()),
            "delimited_symbol" => Some(self.text(node).trim_start_matches(':').trim_matches('"').to_owned()),
            _ => None,
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "comment" | "heredoc_end" => {}
            "module" | "class" => self.declaration(node),
            "singleton_class" => {
                let value = node.child_by_field_name("value");
                if let Some(v) = value.filter(|v| v.kind() != "self") {
                    self.walk(v);
                    if let (true, Some(body)) = (matches!(v.kind(), "constant" | "scope_resolution"), node.child_by_field_name("body")) {
                        let (target, names) = (self.text(v), self.defined_in(body));
                        self.model.mixins.push(Mixin { target, kind: "eval_singleton", decl: self.decl, names });
                    }
                }
                let is_self = value.is_some_and(|v| v.kind() == "self");
                if is_self {
                    self.singleton_class += 1;
                } else {
                    self.other_singleton += 1;
                }
                // in the body self is the singleton class itself (not the class)
                let saved = std::mem::replace(&mut self.context, "other");
                self.with_scope(false, |b| {
                    if let Some(body) = node.child_by_field_name("body") {
                        b.walk(body);
                    }
                    b.heredoc_bodies(node);
                });
                self.context = saved;
                if is_self {
                    self.singleton_class -= 1;
                } else {
                    self.other_singleton -= 1;
                }
            }
            "method" | "singleton_method" => self.method(node),
            "assignment" | "operator_assignment" => {
                let left = node.child_by_field_name("left");
                let right = node.child_by_field_name("right");
                if let Some(l) = left {
                    // constant assignment in a module body or at top level
                    if l.kind() == "constant" && node.kind() == "assignment" && self.caller.is_none() {
                        let alias = right.filter(|r| matches!(r.kind(), "constant" | "scope_resolution")).map(|r| self.text(r));
                        self.model.constants.push(Constant { name: self.text(l), decl: self.decl, alias, conditional: self.conditional > 0 || self.blocks > 0 });
                    }
                    // the target is bound before the value is evaluated (`x = x` reads nil)
                    if matches!(l.kind(), "identifier" | "left_assignment_list" | "destructured_left_assignment" | "rest_assignment") {
                        self.bind_targets(l);
                    } else if l.kind() == "call" && node.kind() == "assignment" {
                        // a.b = v: the attribute writer b=
                        if let Some(r) = l.child_by_field_name("receiver") {
                            self.walk(r);
                        }
                        if let Some(m) = l.child_by_field_name("method") {
                            let name = format!("{}=", self.text(m));
                            let receiver = self.receiver_kind(l.child_by_field_name("receiver"));
                            let constant = l.child_by_field_name("receiver").filter(|_| receiver == "const").map(|r| self.text(r));
                            self.site(name, receiver, constant, false, m);
                        }
                    } else if l.kind() == "call" {
                        // a.b += v: not a call site of its own (Prism: CallOperatorWriteNode)
                        if let Some(r) = l.child_by_field_name("receiver") {
                            self.walk(r);
                        }
                    } else {
                        self.walk(l);
                    }
                }
                if let Some(r) = right {
                    self.walk(r);
                }
            }
            "block" | "do_block" | "lambda" => {
                self.blocks += 1;
                self.with_scope(true, |b| {
                    let parameters = node.child_by_field_name("parameters");
                    if parameters.is_none() {
                        // a block without parameters has the implicit `it` (3.4) and `_1`…`_9`
                        for name in ["it", "_1", "_2", "_3", "_4", "_5", "_6", "_7", "_8", "_9"] {
                            b.declare(name.to_owned());
                        }
                    }
                    b.parameters(parameters);
                    if let Some(body) = node.child_by_field_name("body") {
                        b.walk(body);
                    }
                    b.heredoc_bodies(node);
                });
                self.blocks -= 1;
            }
            "match_pattern" | "test_pattern" => {
                // `expr => pattern`, `expr in pattern` bind like `in` of `case`
                if let Some(value) = node.child_by_field_name("value") {
                    self.walk(value);
                }
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.bind_pattern(pattern);
                }
            }
            "for" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.bind_targets(pattern);
                }
                for child in named(node) {
                    if Some(child) != node.child_by_field_name("pattern") {
                        self.walk(child);
                    }
                }
            }
            "exception_variable" => {
                for child in named(node) {
                    self.bind_targets(child);
                }
            }
            "if_modifier" | "unless_modifier" | "while_modifier" | "until_modifier" | "rescue_modifier" | "if" | "unless" | "case" | "while"
            | "until" | "begin" | "conditional" | "case_match" => {
                self.conditional += 1;
                // modifiers evaluate the condition first: bindings in it precede the body
                if matches!(node.kind(), "if_modifier" | "unless_modifier" | "while_modifier" | "until_modifier") {
                    if let Some(c) = node.child_by_field_name("condition") {
                        self.walk(c);
                    }
                    for child in named(node) {
                        if Some(child) != node.child_by_field_name("condition") {
                            self.walk(child);
                        }
                    }
                } else {
                    self.walk_children(node);
                }
                self.conditional -= 1;
            }
            "in_clause" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.bind_pattern(pattern);
                }
                for child in named(node) {
                    if Some(child) != node.child_by_field_name("pattern") {
                        self.walk(child);
                    }
                }
            }
            "call" => self.call(node),
            // a bare `super`
            "super" => self.site("super".to_owned(), "none", None, false, node),
            "identifier" => {
                let name = self.text(node);
                // a bare `module_function` in a module body
                if name == "module_function" && self.caller.is_none() && self.decl.is_some() && !self.is_local(&name) {
                    self.module_function = true;
                }
                if !self.is_local(&name) && !matches!(name.as_str(), "__FILE__" | "__LINE__" | "__ENCODING__") {
                    self.site(name, "none", None, true, node);
                }
            }
            "pair" => {
                // `key: value`: the key is a label; `key:` alone (Ruby 3.1) is a call/variable
                let key = node.child_by_field_name("key");
                let value = node.child_by_field_name("value");
                match (key, value) {
                    (Some(k), Some(v)) => {
                        // `expr => v`: the key is an expression; `key: v` a label
                        if !matches!(k.kind(), "hash_key_symbol" | "simple_symbol") {
                            self.walk(k);
                        }
                        self.walk(v);
                    }
                    (Some(k), None) => {
                        let name = self.text(k).trim_end_matches(':').to_owned();
                        if !self.is_local(&name) {
                            self.site(name, "none", None, true, k);
                        }
                    }
                    _ => self.walk_children(node),
                }
            }
            // `xs.map(&:m)` sends `m` to each element (Symbol#to_proc): a call of `m` on an
            // unknown receiver, reported and never bound
            "block_argument" => {
                let only = named(node);
                match only.as_slice() {
                    [sym] if matches!(sym.kind(), "simple_symbol" | "delimited_symbol") => {
                        if let Some(name) = self.symbol_name(*sym).filter(|n| !n.is_empty()) {
                            self.site(name, "other", None, false, *sym);
                        }
                    }
                    _ => self.walk_children(node),
                }
            }
            // the name is another method, or none
            "alias" | "undef" => {
                if let Some(decl) = self.decl.filter(|_| self.caller.is_none()) {
                    let names = self.defined_in(node);
                    self.model.decls[decl].dynamic.extend(names);
                }
            }
            "simple_symbol" | "hash_key_symbol" => {}
            "keyword_parameter" | "optional_parameter" => {}
            _ => self.walk_children(node),
        }
    }

    /// the heredoc bodies tree-sitter-ruby puts after the body of a block, method, class
    /// or module (a heredoc started in its last statement).
    fn heredoc_bodies(&mut self, node: Node) {
        for child in named(node) {
            if child.kind() == "heredoc_body" {
                self.walk(child);
            }
        }
    }

    fn bind_pattern(&mut self, node: Node) {
        match node.kind() {
            "identifier" => {
                let n = self.text(node);
                self.declare(n);
            }
            // `key:` without a value binds the variable `key`
            "keyword_pattern" if node.child_by_field_name("value").is_none() => {
                if let Some(key) = node.child_by_field_name("key") {
                    let n = self.text(key).trim_end_matches(':').trim_matches('"').to_owned();
                    self.declare(n);
                }
            }
            "keyword_pattern" => {
                if let Some(value) = node.child_by_field_name("value") {
                    self.bind_pattern(value);
                }
            }
            // `^x` pins and constants do not bind
            "variable_reference_pattern" | "expression_reference_pattern" | "constant" | "scope_resolution" => {}
            _ => {
                for child in named(node) {
                    self.bind_pattern(child);
                }
            }
        }
    }

    fn walk_children(&mut self, node: Node) {
        for child in named(node) {
            self.walk(child);
        }
    }

    fn receiver_kind(&self, receiver: Option<Node>) -> &'static str {
        match receiver.map(|r| r.kind()) {
            None => "none",
            Some("self") => "self",
            Some("constant") | Some("scope_resolution") => "const",
            Some(_) => "other",
        }
    }

    fn call(&mut self, node: Node) {
        let receiver = node.child_by_field_name("receiver");
        let method = node.child_by_field_name("method");
        if let Some(r) = receiver {
            self.walk(r);
        }
        let name = method.map(|m| self.text(m)).unwrap_or_default();
        // `super(…)` is not a method call site
        let ident = !name.is_empty() && name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && method.is_some_and(|m| m.kind() != "super");
        if let (Some(m), true) = (method, ident) {
            let kind = self.receiver_kind(receiver);
            let constant = receiver.filter(|_| kind == "const").map(|r| self.text(r));
            self.site(name.clone(), kind, constant, false, m);
        }
        // every mixin of a constant but the `include M` of a class/module body
        let args: Vec<Node> = node.child_by_field_name("arguments").map(named).unwrap_or_default();
        let via_send = matches!(name.as_str(), "send" | "public_send" | "__send__")
            .then(|| args.first().and_then(|a| self.symbol_name(*a)))
            .flatten()
            .filter(|k| matches!(k.as_str(), "include" | "extend" | "prepend"));
        let mixin_kind: Option<&'static str> = match via_send.as_deref().unwrap_or(name.as_str()) {
            "include" => Some("include"),
            "extend" => Some("extend"),
            "prepend" => Some("prepend"),
            _ => None,
        };
        if let Some(kind) = mixin_kind {
            let body_include = kind == "include"
                && via_send.is_none()
                && receiver.is_none()
                && self.decl.is_some()
                && self.caller.is_none()
                && self.blocks == 0
                && self.singleton_class == 0;
            if !body_include {
                for a in args.iter().skip(usize::from(via_send.is_some())) {
                    if matches!(a.kind(), "constant" | "scope_resolution") {
                        let target = self.text(*a);
                        self.model.dynamic_mixins.push(Mixin { target, kind, decl: self.decl, names: Vec::new() });
                    } else if a.kind() == "identifier" {
                        // a parameter mixed in: the constants passed to this method are mixed in (`def self.helpers(mod)
                        // Action.send(:include, mod) end` … `helpers WebHelpers`)
                        let name = self.text(*a);
                        if let Some(method) = self.caller.map(|c| &self.model.methods[c]).filter(|m| m.parameters.contains(&name)) {
                            let method = method.name.clone();
                            if !self.model.mixing_methods.contains(&method) {
                                self.model.mixing_methods.push(method);
                            }
                        }
                    }
                }
            }
            // `Const.send(:include, M)`: a mixin applied to `Const` from outside its body
            if let (Some(r), true) = (receiver, via_send.is_some()) {
                if matches!(r.kind(), "constant" | "scope_resolution") {
                    let target = self.text(r);
                    self.model.mixins.push(Mixin { target, kind, decl: self.decl, names: Vec::new() });
                }
            }
        }
        if mixin_kind.is_none() && !name.is_empty() {
            for a in args.iter().filter(|a| matches!(a.kind(), "constant" | "scope_resolution")) {
                let target = self.text(*a);
                self.model.const_args.push(ConstArg { method: name.clone(), target, decl: self.decl });
            }
        }
        if let Some(r) = receiver.filter(|r| matches!(r.kind(), "constant" | "scope_resolution")) {
            self.changed_outside(&name, r, node);
        }
        if matches!(name.as_str(), "class_eval" | "module_eval" | "instance_eval" | "class_exec" | "module_exec" | "instance_exec" | "eval") {
            self.string_mixins(node, &args);
        }
        // `super(…)` calls the method of the same name of the ancestors
        if let Some(m) = method.filter(|m| m.kind() == "super") {
            self.site("super".to_owned(), "none", None, false, m);
        }
        // a mixin applied to a constant from outside its body
        if let (Some(r), true) = (receiver, matches!(name.as_str(), "prepend" | "include" | "extend")) {
            let (target, kind) = match r.kind() {
                "constant" | "scope_resolution" => (Some(r), match name.as_str() { "prepend" => "prepend", "include" => "include", _ => "extend" }),
                "call" if r.child_by_field_name("method").is_some_and(|m| self.text(m) == "singleton_class") => (
                    r.child_by_field_name("receiver").filter(|o| matches!(o.kind(), "constant" | "scope_resolution")),
                    "singleton",
                ),
                _ => (None, ""),
            };
            if let Some(t) = target {
                let target = self.text(t);
                self.model.mixins.push(Mixin { target, kind, decl: self.decl, names: Vec::new() });
            }
        }
        if method.is_none() && receiver.is_some() && node.child_by_field_name("arguments").is_some() {
            // `callable.(args)` calls `call` (Prism: CallNode `call` at the node)
            let kind = self.receiver_kind(receiver);
            let constant = receiver.filter(|_| kind == "const").map(|r| self.text(r));
            self.site("call".to_owned(), kind, constant, false, node);
        }
        if receiver.is_none() {
            if matches!(name.as_str(), "require" | "require_relative") {
                let first = node.child_by_field_name("arguments").and_then(|a| named(a).into_iter().next());
                if let Some(path) = first.filter(|f| f.kind() == "string" && named(*f).iter().all(|c| c.kind() == "string_content")) {
                    let text = self.text(path).trim_matches(|c| c == '\'' || c == '"').to_owned();
                    self.model.requires.push((text, name == "require_relative"));
                }
            }
            self.class_body_call(&name, node);
        }
        // the methods defined in the block of `Class.new { … }` or `C.class_eval { … }` belong to another
        // class than the one around it
        let new_class = name == "new" && receiver.is_some_and(|r| matches!(self.text(r).trim_start_matches("::"), "Class" | "Module" | "Struct" | "Data"));
        let other_class = receiver.is_some_and(|r| r.kind() != "self")
            && matches!(name.as_str(), "class_eval" | "module_eval" | "class_exec" | "module_exec" | "instance_eval" | "instance_exec");
        for field in ["arguments", "block"] {
            if let Some(child) = node.child_by_field_name(field) {
                let foreign = field == "block" && (new_class || other_class);
                self.other_singleton += usize::from(foreign);
                self.walk(child);
                self.other_singleton -= usize::from(foreign);
            }
        }
    }

    /// the methods a piece of code defines on the class it runs for; `*` when it may define others.
    fn defined_in(&self, node: Node) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "method" => {
                    out.extend(n.child_by_field_name("name").map(|m| self.text(m)));
                    continue;
                }
                "singleton_method" | "class" | "module" => continue,
                "alias" => {
                    out.extend(n.child_by_field_name("name").map(|m| self.text(m).trim_start_matches(':').to_owned()));
                    continue;
                }
                "undef" => {
                    out.extend(named(n).into_iter().map(|m| self.text(m).trim_start_matches(':').to_owned()));
                    continue;
                }
                "call" => {
                    let name = n.child_by_field_name("method").map(|m| self.text(m)).unwrap_or_default();
                    let args = n.child_by_field_name("arguments").map(named).unwrap_or_default();
                    if DYNAMIC_DEFINITIONS.contains(&name.as_str()) || matches!(name.as_str(), "undef_method" | "remove_method") {
                        // `alias_method :new, :old`
                        let given = if name == "alias_method" { &args[..args.len().min(1)] } else { &args[..] };
                        let literal: Vec<String> = given.iter().filter_map(|a| self.symbol_name(*a)).collect();
                        if literal.is_empty() || name.starts_with("def_delegator") || name == "delegate" {
                            out.push("*".to_owned());
                        }
                        out.extend(literal.iter().map(|l| format!("{l}=")));
                        out.extend(literal);
                    } else if matches!(name.as_str(), "include" | "prepend" | "eval" | "class_eval" | "module_eval" | "instance_eval" | "class_exec" | "module_exec" | "instance_exec" | "send" | "public_send" | "__send__") {
                        out.push("*".to_owned());
                    }
                }
                _ => {}
            }
            stack.extend(named(n));
        }
        out
    }

    /// a class changed from outside its body: `C.class_eval { … }`, `C.define_method(:m)`,
    /// `C.send(:alias_method, …)`, `C.instance_eval { … }`.
    fn changed_outside(&mut self, name: &str, receiver: Node, node: Node) {
        let args: Vec<Node> = node.child_by_field_name("arguments").map(named).unwrap_or_default();
        let sent = matches!(name, "send" | "public_send" | "__send__").then(|| args.first().and_then(|a| self.symbol_name(*a))).flatten();
        let (what, args) = match &sent {
            Some(s) => (s.as_str(), &args[1..]),
            None => (name, &args[..]),
        };
        let (kind, names) = match what {
            "class_eval" | "module_eval" | "class_exec" | "module_exec" | "instance_eval" | "instance_exec" => {
                let names = match node.child_by_field_name("block") {
                    Some(b) => self.defined_in(b),
                    None => vec!["*".to_owned()],
                };
                (if what.starts_with("instance") { "eval_singleton" } else { "eval" }, names)
            }
            "define_method" | "alias_method" | "undef_method" | "remove_method" | "attr_reader" | "attr_writer" | "attr_accessor" | "define_singleton_method" => {
                let literal: Vec<String> = args.iter().filter_map(|a| self.symbol_name(*a)).collect();
                let names = if literal.is_empty() { vec!["*".to_owned()] } else { literal.iter().map(|l| format!("{l}=")).chain(literal.iter().cloned()).collect() };
                (if what == "define_singleton_method" { "eval_singleton" } else { "eval" }, names)
            }
            _ => return,
        };
        if !names.is_empty() {
            let target = self.text(receiver);
            self.model.mixins.push(Mixin { target, kind, decl: self.decl, names });
        }
    }

    /// `include`/`extend`/`prepend` of a constant written in a string (or heredoc) given
    /// to `class_eval` & co.
    fn string_mixins(&mut self, call: Node, args: &[Node]) {
        let mut end = call.end_byte();
        for a in args.iter().filter(|a| a.kind() == "heredoc_beginning") {
            let tag = self.text(*a).trim_start_matches("<<").trim_start_matches(['-', '~']).trim_matches(|c| c == '\'' || c == '"').to_owned();
            let rest = &self.source[end.min(self.source.len())..];
            let mut offset = 0;
            for l in rest.split_inclusive(|b| *b == b'\n') {
                offset += l.len();
                if String::from_utf8_lossy(l).trim() == tag {
                    break;
                }
            }
            end += offset;
        }
        let text = String::from_utf8_lossy(&self.source[call.start_byte()..end.min(self.source.len())]).into_owned();
        let bytes = text.as_bytes();
        for kind in ["include", "extend", "prepend"] {
            let mut from = 0;
            while let Some(found) = text[from..].find(kind) {
                let start = from + found;
                from = start + kind.len();
                if start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
                    continue;
                }
                let tail = text[from..].trim_start_matches([' ', '\t', '(']);
                let constant: String = tail.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == ':').collect();
                let constant = constant.trim_end_matches(':').to_owned();
                if constant.trim_start_matches("::").starts_with(|c: char| c.is_ascii_uppercase()) {
                    self.model.dynamic_mixins.push(Mixin { target: constant, kind, decl: self.decl, names: Vec::new() });
                }
            }
        }
    }

    /// include/extend/prepend/module_function/define_method & co in a module body.
    fn class_body_call(&mut self, name: &str, node: Node) {
        let Some(decl) = self.decl.filter(|_| self.caller.is_none()) else { return };
        let args: Vec<Node> = node.child_by_field_name("arguments").map(named).unwrap_or_default();
        match name {
            "include" | "extend" | "prepend" if self.singleton_class == 0 => {
                for a in &args {
                    match (name, a.kind()) {
                        ("extend", "self") => self.model.decls[decl].extend_self = true,
                        ("include", "constant" | "scope_resolution") => {
                            let t = self.text(*a);
                            self.model.decls[decl].includes.push(t);
                        }
                        ("extend", "constant" | "scope_resolution") => {
                            let t = self.text(*a);
                            self.model.decls[decl].extends.push(t);
                        }
                        ("prepend", _) => self.model.decls[decl].prepends += 1,
                        _ => self.model.decls[decl].dynamic_any = true,
                    }
                }
            }
            "include" | "extend" | "prepend" => {
                // inside class << self: affects the singleton class
                self.model.decls[decl].singleton_prepend = true;
            }
            "module_function" => {
                if args.is_empty() {
                    self.module_function = true;
                } else {
                    for a in &args {
                        if let Some(n) = self.symbol_name(*a) {
                            self.model.decls[decl].module_function_names.push(n);
                        }
                    }
                }
            }
            n if DYNAMIC_DEFINITIONS.contains(&n) => {
                let mut literal = false;
                let accessor = matches!(n, "attr_reader" | "attr_writer" | "attr_accessor" | "attr");
                for a in &args {
                    if let Some(s) = self.symbol_name(*a) {
                        literal = true;
                        if accessor && !s.is_empty() {
                            let signature = self.text(node).lines().next().unwrap_or("").trim().to_owned();
                            self.model.accessors.push(Accessor {
                                name: if n == "attr_writer" { format!("{s}=") } else { s.clone() },
                                decl,
                                kind: n.to_owned(),
                                singleton: self.singleton_class > 0,
                                line_start: line(node),
                                line_end: end_line(node),
                                signature,
                            });
                        }
                        self.model.decls[decl].dynamic.push(s.clone());
                        for suffix in ["=", "?"] {
                            self.model.decls[decl].dynamic.push(format!("{s}{suffix}"));
                        }
                    }
                }
                if !literal || n.starts_with("def_delegator") || n == "delegate" {
                    self.model.decls[decl].dynamic_any = true;
                }
            }
            _ => {}
        }
    }

    fn declaration(&mut self, node: Node) {
        let kind = if node.kind() == "class" { "class" } else { "module" };
        let path = node.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default();
        let superclass = node
            .child_by_field_name("superclass")
            .and_then(|s| named(s).into_iter().next())
            .filter(|s| matches!(s.kind(), "constant" | "scope_resolution"))
            .map(|s| self.text(s));
        // an expression superclass (`< Struct.new(…)`) is evaluated in the outer scope
        if let Some(s) = node.child_by_field_name("superclass") {
            self.walk(s);
        }
        let non_constant_super = node.child_by_field_name("superclass").is_some() && superclass.is_none();
        self.model.decls.push(Decl {
            path,
            kind,
            outer: self.decl,
            superclass: if non_constant_super { Some("?".to_owned()) } else { superclass },
            includes: Vec::new(),
            extends: Vec::new(),
            prepends: 0,
            extend_self: false,
            dynamic: Vec::new(),
            dynamic_any: false,
            method_missing: false,
            singleton_prepend: false,
            // inside a method, a conditional or a block: exists only once that code runs
            conditional: self.conditional > 0 || self.caller.is_some() || self.blocks > 0,
            module_function_names: Vec::new(),
            line_start: line(node),
            line_end: end_line(node),
        });
        let index = self.model.decls.len() - 1;
        let saved = (self.decl.replace(index), std::mem::replace(&mut self.context, "top"), std::mem::replace(&mut self.module_function, false), self.caller.take(), self.singleton_class);
        let saved_conditional = std::mem::replace(&mut self.conditional, if self.model.decls[index].conditional { 1 } else { 0 });
        let saved_blocks = std::mem::replace(&mut self.blocks, 0);
        self.singleton_class = 0;
        self.with_scope(false, |b| {
            if let Some(body) = node.child_by_field_name("body") {
                b.walk(body);
            }
            b.heredoc_bodies(node);
        });
        self.conditional = saved_conditional;
        self.blocks = saved_blocks;
        self.decl = saved.0;
        self.context = saved.1;
        self.module_function = saved.2;
        self.caller = saved.3;
        self.singleton_class = saved.4;
    }

    fn method(&mut self, node: Node) {
        let name = node.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default();
        let object = node.child_by_field_name("object");
        let self_singleton = node.kind() == "singleton_method" && object.is_some_and(|o| o.kind() == "self");
        // `def obj.m` and methods of `class << obj`: singleton methods of another object
        let other = (node.kind() == "singleton_method" && !self_singleton) || self.other_singleton > 0;
        let singleton = self_singleton || other || (node.kind() == "method" && self.singleton_class > 0);
        if let Some(o) = object.filter(|o| o.kind() != "self") {
            self.walk(o);
            // `def C.m`
            if matches!(o.kind(), "constant" | "scope_resolution") {
                let target = self.text(o);
                self.model.mixins.push(Mixin { target, kind: "eval_singleton", decl: self.decl, names: vec![name.clone()] });
            }
        }
        let decl_kind = self.decl.map(|d| self.model.decls[d].kind);
        let context = if other {
            "other"
        } else if singleton {
            if decl_kind == Some("module") { "module_singleton" } else { "class_singleton" }
        } else {
            "instance"
        };
        if name == "method_missing" {
            if let Some(d) = self.decl {
                self.model.decls[d].method_missing = true;
            }
        }
        let body = node.child_by_field_name("body");
        let header_end = body.map(|b| b.start_byte()).unwrap_or(node.end_byte());
        let signature = String::from_utf8_lossy(&self.source[node.start_byte()..header_end]).split_whitespace().collect::<Vec<_>>().join(" ");
        let parameters = node
            .child_by_field_name("parameters")
            .map(|p| named(p).into_iter().filter_map(|x| x.child_by_field_name("name").or((x.kind() == "identifier").then_some(x))).map(|n| self.text(n)).collect())
            .unwrap_or_default();
        let method_index = {
            self.model.methods.push(Method {
                name: name.clone(),
                decl: if other { None } else { self.decl },
                singleton,
                module_function: self.module_function && !singleton,
                conditional: self.conditional > 0 || self.blocks > 0 || self.caller.is_some() || self.decl.is_some_and(|d| self.model.decls[d].conditional),
                line_start: line(node),
                line_end: end_line(node),
                signature,
                parameters,
                complexity: body.map(|b| complexity(b, self.source)),
            });
            Some(self.model.methods.len() - 1)
        };
        let saved = (std::mem::replace(&mut self.context, context), std::mem::replace(&mut self.caller, method_index), self.conditional, std::mem::replace(&mut self.blocks, 0));
        self.conditional = 0;
        self.with_scope(false, |b| {
            b.parameters(node.child_by_field_name("parameters"));
            if let Some(body) = body {
                b.walk(body);
            }
            b.heredoc_bodies(node);
        });
        self.context = saved.0;
        self.caller = saved.1;
        self.conditional = saved.2;
        self.blocks = saved.3;
    }
}

/// Cyclomatic complexity of a method body (the rules of the previous visitor).
fn complexity(body: Node, source: &[u8]) -> ComplexityMetrics {
    fn visit(node: Node, source: &[u8], builder: &mut ComplexityBuilder) {
        match node.kind() {
            "if" | "unless" => {
                builder.add_branch();
                builder.enter_scope();
            }
            "elsif" | "else" | "when" | "conditional" => builder.add_branch(),
            "case" => builder.enter_scope(),
            "for" | "while" | "until" | "do_block" | "block" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "rescue" | "ensure" => builder.add_exception_handler(),
            "binary" => {
                if let Some(op) = node.child_by_field_name("operator") {
                    if matches!(op.utf8_text(source).unwrap_or(""), "&&" | "||" | "and" | "or") {
                        builder.add_logical_operator();
                    }
                }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            visit(child, source, builder);
        }
        if matches!(node.kind(), "if" | "unless" | "for" | "while" | "until" | "case" | "do_block" | "block") {
            builder.exit_scope();
        }
    }
    let mut builder = ComplexityBuilder::new();
    visit(body, source, &mut builder);
    builder.build()
}

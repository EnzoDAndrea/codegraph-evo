// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! package, imports,
//! declarations and call sites of one Kotlin file from the tree-sitter tree, with the
//! scope facts the cross-file resolution (`kotlin_bindings` in the server) needs: the
//! receiver form of each site, local functions and local names visible at it, whether it
//! is inside a lambda or an anonymous object (unknown implicit receiver).

use crate::context::Context;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use tree_sitter::Node;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Import {
    pub path: Vec<String>,
    pub alias: Option<String>,
    pub star: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Super {
    pub path: Vec<String>,
    /// `: B(…)` (a class) rather than `: I` (interface or delegation).
    pub call: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Decl {
    /// class, interface, object, companion, enum, function, property, constructor, typealias
    pub kind: String,
    pub name: String,
    pub parent: Option<usize>,
    /// Declared inside a function body (local declaration).
    pub local: bool,
    /// Extension receiver type as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receiver: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supers: Vec<Super>,
    /// `inner class` (has the outer instance as implicit receiver).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inner: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_params: Vec<String>,
    /// bounds of an extension function's own type parameters (`<T : B>`, `where T : B`), as
    /// (parameter, bound as written).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_bounds: Vec<(String, String)>,
    /// the value parameters of an extension function, text without whitespace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext_params: Option<String>,
    /// the last value parameter of a function has a function type: its receiver type as
    /// written (`""` without receiver).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fn_param: Option<String>,
    /// declared return type of a function or declared type of a non-local property, as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ret: Option<String>,
    /// (minimum, maximum) number of value arguments of a function (maximum None: `vararg`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arity: Option<(usize, Option<usize>)>,
    /// `val`/`var` parameters of the primary constructor of a class (name, type as written).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ctor_props: Vec<(String, String)>,
    /// declared in the body of this enum constant (a member of its anonymous class, not of the
    /// enum class `parent`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// declared `private` (a top-level one is visible in its file only)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    /// a member function of an anonymous object (`object : T { override fun … }`) declared
    /// in a function body: part of its owner's body, not a call level.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub object_member: bool,
    pub start: usize,
    pub end: usize,
    pub line: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Receiver {
    None,
    Path { names: Vec<String> },
    This { label: Option<String> },
    Super,
    Expr,
    /// a string literal (`"x".f()`)
    Str,
    /// the result of the call `name(…)` (range `start..end`) on `recv` (`a().f()`, `x.a().f()`)
    /// (`local`: the name is a local function or shadowed by a local)
    Call { start: usize, end: usize, name: String, recv: Box<Receiver>, local: bool },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Site {
    /// call, infix, delegated, reference
    pub kind: String,
    pub name: String,
    pub receiver: Receiver,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    /// Innermost enclosing declaration.
    pub caller: Option<usize>,
    /// Inside a lambda, anonymous function or object literal.
    pub in_lambda: bool,
    /// The callee name is a local function visible here (declaration index).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_fun: Option<usize>,
    /// The callee name (or the first name of the receiver path) is a local variable or
    /// parameter here.
    pub shadowed: bool,
    /// the innermost lambda, anonymous function or object literal around the site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lambda: Option<usize>,
    /// a call with one trailing lambda without label: value arguments + 1 (None with a named or
    /// spread argument).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lambda_arity: Option<usize>,
    /// the first name of the `Path` receiver is the parameter (lambda, position) of a lambda literal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub param: Option<(usize, usize)>,
    /// the number of arguments given, the trailing lambda included (None: a spread argument, or a
    /// graph of an older parser).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given: Option<usize>,
}

/// one link of a receiver chain (`a.b().c`), read from the left.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Link {
    /// The name (`this` for a `this` head without label).
    pub name: String,
    /// `name(…)`: a call.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub call: bool,
    /// Head only: a local variable, parameter or local function.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local: bool,
    /// Head only: the declared type of the local, as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
    /// Head only: `this` without label.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub this: bool,
    /// head only: the parameter (lambda, position) of a lambda literal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub param: Option<(usize, usize)>,
}

/// an explicit parameter of a lambda literal.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LambdaParam {
    /// The type as written (`{ x: Foo -> … }`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
    /// A destructuring declaration `(a, b)`: never typed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub destructured: bool,
}

/// a lambda literal, anonymous function or object literal.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Lambda {
    /// The lambda around this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<usize>,
    /// The call site whose only trailing lambda (without label) this is (a copy: the file node keeps no sites).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<Site>,
    /// That call also has value arguments.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub args: bool,
    /// An anonymous function or an object literal (its own `this`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub object: bool,
    /// the receiver chain of that call (`e.f {…}`), or of the only value argument of `with(e) {…}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recv: Option<Vec<Link>>,
    /// the explicit parameters of a lambda literal (None: none, `it` is the only parameter).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Vec<LambdaParam>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Model {
    pub package: Vec<String>,
    pub imports: Vec<Import>,
    pub decls: Vec<Decl>,
    pub sites: Vec<Site>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lambdas: Vec<Lambda>,
}

#[derive(Default, Clone)]
struct Scope {
    names: HashSet<String>,
    /// declared types of the names declared with one.
    types: std::collections::HashMap<String, String>,
    funs: Vec<(String, usize)>,
    /// the names that are parameters (lambda, position) of the lambda literal of this scope.
    params: std::collections::HashMap<String, (usize, usize)>,
}

struct Builder<'a> {
    src: &'a [u8],
    m: Model,
    scopes: Vec<Scope>,
    /// the innermost lambda being read and the trailing lambdas of the calls read so far
    /// (start byte of the lambda literal → call site, value arguments).
    lambda: Option<usize>,
    trailing: std::collections::HashMap<usize, (usize, bool, Option<Vec<Link>>)>,
    /// the context parameters of the declarations, by where each one starts.
    contexts: &'a [Context],
}

/// at most this many links in a receiver chain.
const MAX_CHAIN: usize = 8;

/// the kinds of a written type.
const TYPE_KINDS: &[&str] = &["user_type", "nullable_type", "function_type", "parenthesized_type", "not_nullable_type"];

pub fn analyze(root: Node, src: &[u8], contexts: &[Context]) -> Model {
    let mut b = Builder { src, m: Model::default(), scopes: Vec::new(), lambda: None, trailing: Default::default(), contexts };
    b.file(root);
    b.m
}

/// Named children without comments (extras can sit inside expressions, e.g. a chain).
/// ERROR and MISSING nodes are skipped with their content, so a file with syntax errors keeps
/// only its error-free subtrees (an error-free tree is unchanged).
fn named_children<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).filter(|c| !matches!(c.kind(), "line_comment" | "multiline_comment") && !c.is_error() && !c.is_missing()).collect()
}

fn children<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.children(&mut c).collect()
}

fn child_of_kind<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    named_children(n).into_iter().find(|c| c.kind() == kind)
}

impl<'a> Builder<'a> {
    /// Source text; identifiers lose their backticks (`` `a b` `` is the name `a b`).
    fn text(&self, n: Node) -> String {
        let t = n.utf8_text(self.src).unwrap_or("");
        if matches!(n.kind(), "simple_identifier" | "type_identifier") && t.len() >= 2 && t.starts_with('`') && t.ends_with('`') {
            return t[1..t.len() - 1].to_string();
        }
        t.to_string()
    }

    fn file(&mut self, root: Node) {
        for c in named_children(root) {
            match c.kind() {
                "package_header" => {
                    if let Some(id) = child_of_kind(c, "identifier") {
                        self.m.package = self.ident_path(id);
                    }
                }
                "import_list" => {
                    for h in named_children(c) {
                        if h.kind() == "import_header" {
                            self.import(h);
                        }
                    }
                }
                "import_header" => self.import(c),
                "getter" | "setter" => {
                    let prop = self.m.decls.iter().rposition(|d| d.parent.is_none() && d.kind == "property");
                    if let Some(p) = prop {
                        self.m.decls[p].end = c.end_byte();
                    }
                    self.accessor(c, prop, false);
                }
                _ => self.decl_or_stmt(c, None, false, false),
            }
        }
    }

    fn ident_path(&self, id: Node) -> Vec<String> {
        named_children(id).into_iter().filter(|c| c.kind() == "simple_identifier").map(|c| self.text(c)).collect()
    }

    fn import(&mut self, h: Node) {
        let Some(id) = child_of_kind(h, "identifier") else { return };
        let path = self.ident_path(id);
        let star = child_of_kind(h, "wildcard_import").is_some();
        let alias = child_of_kind(h, "import_alias").and_then(|a| child_of_kind(a, "type_identifier")).map(|t| self.text(t));
        self.m.imports.push(Import { path, alias, star });
    }

    fn add_decl(&mut self, kind: &str, name: String, n: Node, parent: Option<usize>, local: bool) -> usize {
        self.m.decls.push(Decl {
            kind: kind.into(),
            name,
            parent,
            local,
            receiver: None,
            supers: Vec::new(),
            inner: false,
            type_params: Vec::new(),
            type_bounds: Vec::new(),
            ext_params: None,
            last_fn_param: None,
            ret: None,
            arity: None,
            ctor_props: Vec::new(),
            entry: None,
            object_member: false,
            private: child_of_kind(n, "modifiers").is_some_and(|m| {
                named_children(m).iter().any(|c| c.kind() == "visibility_modifier" && self.text(*c) == "private")
            }),
            start: n.start_byte(),
            end: n.end_byte(),
            line: n.start_position().row + 1,
        });
        self.m.decls.len() - 1
    }

    fn declare_name(&mut self, name: String) {
        if let Some(s) = self.scopes.last_mut() {
            s.types.remove(&name);
            s.params.remove(&name);
            s.names.insert(name);
        }
    }

    /// a name declared with its type as written (None: no type).
    fn declare_typed(&mut self, name: String, ty: Option<String>) {
        self.declare_name(name.clone());
        if let (Some(s), Some(t)) = (self.scopes.last_mut(), ty) {
            s.types.insert(name, t);
        }
    }

    /// the context parameters of the declaration that starts at `start` are names of its body.
    fn declare_context(&mut self, start: usize) {
        for item in self.contexts.iter().filter(|c| c.declaration == start).flat_map(|c| &c.items) {
            if let Some(name) = item.name.clone().filter(|n| n != "_") {
                self.declare_typed(name, Some(item.ty.clone()));
            }
        }
    }

    /// the identifier and declared type of a `variable_declaration`/`parameter`.
    fn typed_name(&self, n: Node) -> Option<(String, Option<String>)> {
        let id = child_of_kind(n, "simple_identifier")?;
        let ty = named_children(n).into_iter().find(|c| TYPE_KINDS.contains(&c.kind())).map(|t| self.text(t));
        Some((self.text(id), ty))
    }

    /// A declaration or statement; `parent` is the enclosing declaration, `local` whether
    /// we are in a function body, `lambda` whether inside a lambda/object literal.
    fn decl_or_stmt(&mut self, n: Node, parent: Option<usize>, local: bool, lambda: bool) {
        match n.kind() {
            "class_declaration" | "object_declaration" | "companion_object" => self.class(n, parent, local, lambda),
            "function_declaration" => self.function(n, parent, local, lambda),
            "property_declaration" => self.property(n, parent, local, lambda),
            "secondary_constructor" => {
                let idx = self.add_decl("constructor", "<init>".into(), n, parent, local);
                self.scopes.push(Scope::default());
                for c in named_children(n) {
                    match c.kind() {
                        "function_value_parameters" => self.params(c, Some(idx), lambda),
                        "constructor_delegation_call" => self.delegation_call(c, Some(idx), lambda),
                        "statements" | "function_body" => self.body(c, Some(idx), lambda),
                        _ => {}
                    }
                }
                self.scopes.pop();
            }
            "anonymous_initializer" => {
                // an `init` block is the caller of its calls (not of those in a lambda or an object)
                let idx = if lambda { parent } else { Some(self.add_decl("init", "init".into(), n, parent, local)) };
                self.scopes.push(Scope::default());
                for c in named_children(n) {
                    self.expr(c, idx, lambda);
                }
                self.scopes.pop();
            }
            "type_alias" => {
                if let Some(t) = child_of_kind(n, "type_identifier") {
                    let name = self.text(t);
                    self.add_decl("typealias", name, n, parent, local);
                }
            }
            _ => self.expr(n, parent, lambda),
        }
    }

    fn class(&mut self, n: Node, parent: Option<usize>, local: bool, lambda: bool) {
        let kids = children(n);
        let kw = |k: &str| kids.iter().any(|c| c.kind() == k);
        let kind = if n.kind() == "companion_object" {
            "companion"
        } else if n.kind() == "object_declaration" {
            "object"
        } else if kw("interface") {
            "interface"
        } else if kw("enum") {
            "enum"
        } else {
            "class"
        };
        let name = child_of_kind(n, "type_identifier").map(|t| self.text(t)).unwrap_or_else(|| "Companion".into());
        if local {
            self.declare_name(name.clone());
        }
        let idx = self.add_decl(kind, name, n, parent, local);
        self.m.decls[idx].inner = child_of_kind(n, "modifiers").is_some_and(|m| {
            named_children(m).iter().any(|c| c.kind() == "class_modifier" && self.text(*c) == "inner")
        });
        self.m.decls[idx].type_params = self.type_params(n);
        let mut supers = Vec::new();
        for c in named_children(n) {
            if c.kind() == "delegation_specifier" {
                if let Some(s) = self.super_of(c, Some(idx), lambda) {
                    supers.push(s);
                }
            }
        }
        self.m.decls[idx].supers = supers;
        self.scopes.push(Scope::default());
        for c in named_children(n) {
            match c.kind() {
                "primary_constructor" => {
                    for p in named_children(c) {
                        if p.kind() == "class_parameter" && child_of_kind(p, "binding_pattern_kind").is_some() {
                            if let Some((name, Some(ty))) = self.typed_name(p) {
                                self.m.decls[idx].ctor_props.push((name, ty));
                            }
                        }
                        if p.kind() == "class_parameter" {
                            for x in named_children(p) {
                                if x.kind() != "simple_identifier" {
                                    self.expr(x, Some(idx), lambda);
                                }
                            }
                        }
                    }
                }
                "class_body" | "enum_class_body" => self.class_body(c, idx, lambda),
                _ => {}
            }
        }
        self.scopes.pop();
    }

    fn super_of(&mut self, spec: Node, owner: Option<usize>, lambda: bool) -> Option<Super> {
        let first = named_children(spec).into_iter().next()?;
        match first.kind() {
            "constructor_invocation" => {
                let ty = child_of_kind(first, "user_type")?;
                let path = self.type_path(ty);
                let name = path.last().cloned().unwrap_or_default();
                self.m.sites.push(self.site("delegated", name, Receiver::None, first, owner, lambda, None, false));
                if let Some(args) = child_of_kind(first, "value_arguments") {
                    self.expr(args, owner, lambda);
                }
                Some(Super { path, call: true })
            }
            "user_type" => Some(Super { path: self.type_path(first), call: false }),
            "explicit_delegation" => {
                let ty = child_of_kind(first, "user_type")?;
                let path = self.type_path(ty);
                for c in named_children(first) {
                    if c.kind() != "user_type" {
                        self.expr(c, owner, lambda);
                    }
                }
                Some(Super { path, call: false })
            }
            _ => None,
        }
    }

    fn type_params(&self, n: Node) -> Vec<String> {
        child_of_kind(n, "type_parameters")
            .map(|tp| named_children(tp).into_iter().filter_map(|p| child_of_kind(p, "type_identifier")).map(|t| self.text(t)).collect())
            .unwrap_or_default()
    }

    /// (type parameter, bound as written) from `<T : B>` and `where T : B`.
    fn type_bounds(&self, n: Node) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if let Some(tp) = child_of_kind(n, "type_parameters") {
            for p in named_children(tp).into_iter().filter(|p| p.kind() == "type_parameter") {
                let Some(name) = child_of_kind(p, "type_identifier") else { continue };
                for b in named_children(p) {
                    if !matches!(b.kind(), "type_identifier" | "type_parameter_modifiers") {
                        out.push((self.text(name), self.text(b)));
                    }
                }
            }
        }
        if let Some(tc) = child_of_kind(n, "type_constraints") {
            for c in named_children(tc).into_iter().filter(|c| c.kind() == "type_constraint") {
                let kids = named_children(c);
                let Some(name) = kids.iter().find(|k| k.kind() == "type_identifier") else { continue };
                for b in kids.iter().filter(|k| !matches!(k.kind(), "type_identifier" | "annotation")) {
                    out.push((self.text(*name), self.text(*b)));
                }
            }
        }
        out
    }

    fn type_path(&self, ty: Node) -> Vec<String> {
        named_children(ty).into_iter().filter(|c| c.kind() == "type_identifier").map(|c| self.text(c)).collect()
    }

    fn class_body(&mut self, body: Node, owner: usize, lambda: bool) {
        for c in named_children(body) {
            if c.kind() == "enum_entry" {
                // `X(args)`: a call of the enum class constructor (span: the arguments).
                if let Some(args) = child_of_kind(c, "value_arguments") {
                    let name = self.m.decls[owner].name.clone();
                    self.m.sites.push(self.site("delegated", name, Receiver::None, args, Some(owner), lambda, None, false));
                }
                if let Some(cb) = child_of_kind(c, "class_body") {
                    for x in named_children(c) {
                        if x.kind() == "value_arguments" {
                            self.expr(x, Some(owner), lambda);
                        }
                    }
                    self.scopes.push(Scope::default());
                    let first = self.m.decls.len();
                    for x in named_children(cb) {
                        self.decl_or_stmt(x, Some(owner), false, true);
                    }
                    // the members of the constant's body belong to its anonymous class
                    let entry = child_of_kind(c, "simple_identifier").map(|id| self.text(id));
                    for d in &mut self.m.decls[first..] {
                        if d.parent == Some(owner) {
                            d.entry = entry.clone();
                        }
                    }
                    self.scopes.pop();
                } else {
                    for x in named_children(c) {
                        self.expr(x, Some(owner), lambda);
                    }
                }
                continue;
            }
            // After an initializer and a newline the grammar's automatic semicolon ends the
            // property: its `get()`/`set()` follow as members. They belong to the property.
            if matches!(c.kind(), "getter" | "setter") {
                let prop = self.m.decls.iter().rposition(|d| d.parent == Some(owner) && d.kind == "property");
                if let Some(p) = prop {
                    self.m.decls[p].end = c.end_byte();
                }
                self.accessor(c, prop.or(Some(owner)), lambda);
                continue;
            }
            self.decl_or_stmt(c, Some(owner), false, lambda);
        }
    }

    fn accessor(&mut self, c: Node, owner: Option<usize>, lambda: bool) {
        // an accessor with a body is the caller of its calls, under the name of its property
        let property = owner.filter(|&o| !lambda && self.m.decls[o].kind == "property" && !self.m.decls[o].local);
        let owner = match property {
            Some(o) if child_of_kind(c, "function_body").is_some() => {
                let name = self.m.decls[o].name.clone();
                let line = self.m.decls[o].line;
                let i = self.add_decl(c.kind(), name, c, owner, false);
                // the node starts where its name is written
                self.m.decls[i].line = line;
                Some(i)
            }
            _ => owner,
        };
        self.scopes.push(Scope::default());
        if let Some(o) = property {
            self.declare_context(self.m.decls[o].start);
        }
        for x in named_children(c) {
            if x.kind() == "parameter_with_optional_type" {
                if let Some(id) = child_of_kind(x, "simple_identifier") {
                    let name = self.text(id);
                    self.declare_name(name);
                }
            } else if x.kind() == "function_body" {
                self.body(x, owner, lambda);
            }
        }
        self.scopes.pop();
    }

    fn function(&mut self, n: Node, parent: Option<usize>, local: bool, lambda: bool) {
        let kids = named_children(n);
        let name = kids.iter().find(|c| c.kind() == "simple_identifier").map(|c| self.text(*c)).unwrap_or_default();
        let idx = self.add_decl("function", name.clone(), n, parent, local);
        self.m.decls[idx].type_params = self.type_params(n);
        // `fun T.f()`: a type before the name.
        let name_pos = kids.iter().position(|c| c.kind() == "simple_identifier");
        if let Some(p) = name_pos {
            if let Some(t) = kids[..p].iter().rev().find(|c| matches!(c.kind(), "user_type" | "nullable_type" | "parenthesized_type" | "function_type")) {
                self.m.decls[idx].receiver = Some(self.text(*t));
                self.m.decls[idx].type_bounds = self.type_bounds(n);
                let params = kids.iter().find(|c| c.kind() == "function_value_parameters").map(|c| self.text(*c)).unwrap_or_default();
                self.m.decls[idx].ext_params = Some(params.split_whitespace().collect());
            }
        }
        // a function type as the last value parameter (receiver as written)
        if let Some(ps) = kids.iter().find(|c| c.kind() == "function_value_parameters") {
            if let Some(last) = named_children(*ps).into_iter().filter(|p| p.kind() == "parameter").last() {
                if let Some(ft) = child_of_kind(last, "function_type") {
                    // the receiver is the text before the parameter list, without its `.` (`A.B.() -> R`)
                    let receiver = named_children(ft).into_iter().find(|c| c.kind() == "function_type_parameters").map(|params| {
                        let text = std::str::from_utf8(&self.src[ft.start_byte()..params.start_byte()]).unwrap_or("");
                        text.trim().trim_end_matches('.').trim().to_string()
                    });
                    self.m.decls[idx].last_fn_param = receiver;
                }
            }
        }
        // declared return type and arity
        if let Some(pp) = kids.iter().position(|c| c.kind() == "function_value_parameters") {
            self.m.decls[idx].ret = kids[pp + 1..].iter().find(|c| TYPE_KINDS.contains(&c.kind())).map(|t| self.text(*t));
            self.m.decls[idx].arity = Some(self.arity(kids[pp]));
        }
        if local {
            if let Some(s) = self.scopes.last_mut() {
                s.funs.push((name, idx));
            }
        }
        self.scopes.push(Scope::default());
        self.declare_context(n.start_byte());
        for c in kids {
            match c.kind() {
                "function_value_parameters" => self.params(c, Some(idx), lambda),
                "function_body" => self.body(c, Some(idx), lambda),
                _ => {}
            }
        }
        self.scopes.pop();
    }

    /// (minimum, maximum) value arguments of `function_value_parameters`.
    fn arity(&self, ps: Node) -> (usize, Option<usize>) {
        // (has a default, vararg) per parameter
        let mut params: Vec<(bool, bool)> = Vec::new();
        let mut vararg = false;
        for c in children(ps) {
            match c.kind() {
                "parameter_modifiers" => vararg = self.text(c).split_whitespace().any(|w| w == "vararg"),
                "parameter" => {
                    params.push((false, vararg));
                    vararg = false;
                }
                "=" => {
                    if let Some(p) = params.last_mut() {
                        p.0 = true;
                    }
                }
                _ => {}
            }
        }
        let min = params.iter().filter(|(d, v)| !d && !v).count();
        let max = if params.iter().any(|(_, v)| *v) { None } else { Some(params.len()) };
        (min, max)
    }

    fn params(&mut self, ps: Node, owner: Option<usize>, lambda: bool) {
        for p in named_children(ps) {
            if p.kind() == "parameter" {
                if let Some((name, ty)) = self.typed_name(p) {
                    self.declare_typed(name, ty);
                }
            } else {
                // default values
                self.expr(p, owner, lambda);
            }
        }
    }

    fn body(&mut self, b: Node, owner: Option<usize>, lambda: bool) {
        for c in named_children(b) {
            if c.kind() == "statements" {
                for s in named_children(c) {
                    self.decl_or_stmt(s, owner, true, lambda);
                }
            } else {
                self.decl_or_stmt(c, owner, true, lambda);
            }
        }
    }

    fn property(&mut self, n: Node, parent: Option<usize>, local: bool, lambda: bool) {
        let mut names = Vec::new();
        let mut types: Vec<Option<String>> = Vec::new();
        for c in named_children(n) {
            match c.kind() {
                "variable_declaration" => {
                    if let Some((name, ty)) = self.typed_name(c) {
                        names.push(name);
                        types.push(ty);
                    }
                }
                "multi_variable_declaration" => {
                    for v in named_children(c) {
                        if let Some(id) = child_of_kind(v, "simple_identifier") {
                            names.push(self.text(id));
                            types.push(None);
                        }
                    }
                }
                _ => {}
            }
        }
        let idx = if !local && names.len() == 1 {
            let i = self.add_decl("property", names[0].clone(), n, parent, local);
            self.m.decls[i].ret = types[0].clone();
            // extension property
            let kids = named_children(n);
            if let Some(vpos) = kids.iter().position(|c| c.kind() == "variable_declaration") {
                if let Some(t) = kids[..vpos].iter().rev().find(|c| matches!(c.kind(), "user_type" | "nullable_type")) {
                    self.m.decls[i].receiver = Some(self.text(*t));
                }
            }
            Some(i)
        } else {
            None
        };
        let owner = if idx.is_some() { idx } else { parent };
        for c in named_children(n) {
            match c.kind() {
                "variable_declaration" | "multi_variable_declaration" | "binding_pattern_kind" | "modifiers" | "type_parameters" | "user_type" | "nullable_type" => {}
                "getter" | "setter" => self.accessor(c, owner, lambda),
                _ => self.expr(c, owner, lambda),
            }
        }
        if local {
            for (name, ty) in names.into_iter().zip(types) {
                self.declare_typed(name, ty);
            }
        }
    }

    fn is_local_name(&self, name: &str) -> bool {
        self.scopes.iter().any(|s| s.names.contains(name))
    }

    /// The innermost local declaration of `name`: a function (its index) or a variable.
    fn local_lookup(&self, name: &str) -> (Option<usize>, bool) {
        for s in self.scopes.iter().rev() {
            if s.names.contains(name) {
                return (None, true);
            }
            if let Some((_, i)) = s.funs.iter().rev().find(|(n, _)| n == name) {
                return (Some(*i), false);
            }
        }
        (None, false)
    }

    /// the declared type of the innermost local variable `name` (None: none or not typed).
    fn local_type(&self, name: &str) -> Option<String> {
        for s in self.scopes.iter().rev() {
            if s.names.contains(name) {
                return s.types.get(name).cloned();
            }
            if s.funs.iter().any(|(n, _)| n == name) {
                return None;
            }
        }
        None
    }

    fn local_fun(&self, name: &str) -> Option<usize> {
        self.local_lookup(name).0
    }

    /// the innermost local `name` is a parameter (lambda, position) of a lambda literal.
    fn lambda_param(&self, name: &str) -> Option<(usize, usize)> {
        for s in self.scopes.iter().rev() {
            if s.names.contains(name) {
                return s.params.get(name).copied();
            }
            if s.funs.iter().any(|(n, _)| n == name) {
                return None;
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn site(&self, kind: &str, name: String, receiver: Receiver, n: Node, caller: Option<usize>, lambda: bool, local_fun: Option<usize>, shadowed: bool) -> Site {
        Site {
            kind: kind.into(),
            name,
            receiver,
            start: n.start_byte(),
            end: n.end_byte(),
            line: n.start_position().row + 1,
            caller,
            in_lambda: lambda,
            local_fun,
            shadowed,
            lambda: self.lambda,
            lambda_arity: None,
            param: None,
            given: self.given(n),
        }
    }

    /// the arguments written at a call node (`f(a, b) { … }` is a call around a call).
    fn given(&self, n: Node) -> Option<usize> {
        let mut count = 0;
        let mut lists = Vec::new();
        match n.kind() {
            "call_expression" => {
                let kids = named_children(n);
                let suffix = *kids.get(1)?;
                lists.push(suffix);
                let only_lambda = named_children(suffix).iter().all(|c| c.kind() == "annotated_lambda");
                if only_lambda && kids[0].kind() == "call_expression" {
                    if let Some(inner) = named_children(kids[0]).get(1).filter(|s| child_of_kind(**s, "annotated_lambda").is_none()) {
                        lists.push(*inner);
                    }
                }
            }
            "infix_expression" => return Some(1),
            _ => return None,
        }
        for c in lists.into_iter().flat_map(named_children) {
            match c.kind() {
                "annotated_lambda" => count += 1,
                "value_arguments" => {
                    for a in named_children(c).into_iter().filter(|a| a.kind() == "value_argument") {
                        if children(a).iter().any(|k| matches!(k.kind(), "*" | "spread_expression")) {
                            return None;
                        }
                        count += 1;
                    }
                }
                _ => {}
            }
        }
        Some(count)
    }

    /// Receiver expression -> receiver form.
    fn receiver(&self, r: Node) -> Receiver {
        match r.kind() {
            "this_expression" => Receiver::This { label: child_of_kind(r, "type_identifier").map(|t| self.text(t)) },
            "super_expression" => Receiver::Super,
            "simple_identifier" => Receiver::Path { names: vec![self.text(r)] },
            "navigation_expression" => match self.nav_path(r) {
                Some(names) => Receiver::Path { names },
                None => Receiver::Expr,
            },
            "string_literal" => Receiver::Str,
            "call_expression" => {
                let callee = named_children(r).into_iter().next();
                let (name, recv) = match callee {
                    Some(c) if c.kind() == "simple_identifier" => (self.text(c), Receiver::None),
                    Some(c) if c.kind() == "navigation_expression" => {
                        let kids = named_children(c);
                        let id = kids.get(1).and_then(|s| child_of_kind(*s, "simple_identifier"));
                        match id {
                            Some(id) => (self.text(id), self.receiver(kids[0])),
                            None => return Receiver::Expr,
                        }
                    }
                    _ => return Receiver::Expr,
                };
                let local = matches!(recv, Receiver::None) && {
                    let (local_fun, shadowed) = self.local_lookup(&name);
                    local_fun.is_some() || shadowed
                };
                Receiver::Call { start: r.start_byte(), end: r.end_byte(), name, recv: Box::new(recv), local }
            }
            _ => Receiver::Expr,
        }
    }

    /// a.b.c with plain `.` and identifiers only.
    fn nav_path(&self, n: Node) -> Option<Vec<String>> {
        match n.kind() {
            "simple_identifier" => Some(vec![self.text(n)]),
            "navigation_expression" => {
                let kids = named_children(n);
                let suffix = kids.get(1)?;
                let dot = children(*suffix).into_iter().next()?;
                if dot.kind() != "." {
                    return None;
                }
                let id = child_of_kind(*suffix, "simple_identifier")?;
                let mut p = self.nav_path(kids[0])?;
                p.push(self.text(id));
                Some(p)
            }
            _ => None,
        }
    }

    fn delegation_call(&mut self, c: Node, owner: Option<usize>, lambda: bool) {
        let name = if children(c).iter().any(|x| x.kind() == "super") { "super" } else { "this" };
        self.m.sites.push(self.site("delegated", name.into(), Receiver::None, c, owner, lambda, None, false));
        for x in named_children(c) {
            self.expr(x, owner, lambda);
        }
    }

    fn call(&mut self, n: Node, owner: Option<usize>, lambda: bool) {
        let kids = named_children(n);
        // the callee may be an error subtree (skipped)
        let Some(&callee) = kids.first() else { return };
        let suffix = kids.get(1).copied();
        // `f(x) { … }` is parsed as call(call(f, (x)), { … }): one call.
        if callee.kind() == "call_expression" && suffix.is_some_and(|s| named_children(s).iter().all(|c| c.kind() == "annotated_lambda")) {
            let inner = named_children(callee);
            if inner.get(1).is_some_and(|s| named_children(*s).iter().any(|c| c.kind() == "value_arguments") && !named_children(*s).iter().any(|c| c.kind() == "annotated_lambda")) {
                let before = self.m.sites.len();
                let recv = self.lambda_receiver(inner[0], Some(inner[1]));
                self.call_site(inner[0], n, owner, lambda);
                self.trailing_lambda(suffix.unwrap(), before, Some(inner[1]), recv);
                for s in [inner[1], suffix.unwrap()] {
                    self.suffix(s, owner, lambda);
                }
                return;
            }
        }
        let before = self.m.sites.len();
        let recv = suffix.filter(|s| named_children(*s).iter().any(|c| c.kind() == "annotated_lambda")).and_then(|s| self.lambda_receiver(callee, Some(s)));
        self.call_site(callee, n, owner, lambda);
        if let Some(s) = suffix {
            self.trailing_lambda(s, before, Some(s), recv);
            self.suffix(s, owner, lambda);
        }
    }

    /// the only trailing lambda (without label) of the call whose site is `site` (when the
    /// call pushed one).
    /// `args_suffix` is the call suffix holding the value arguments (if any); `recv` the receiver
    /// chain of the call, recorded on the lambda.
    fn trailing_lambda(&mut self, suffix: Node, site: usize, args_suffix: Option<Node>, recv: Option<Vec<Link>>) {
        if self.m.sites.len() <= site || !matches!(self.m.sites[site].kind.as_str(), "call") {
            return;
        }
        let value_args = args_suffix.and_then(|s| child_of_kind(s, "value_arguments"));
        let args = value_args.is_some();
        let lambdas: Vec<Node> = named_children(suffix).into_iter().filter(|c| c.kind() == "annotated_lambda").collect();
        if let [annotated] = lambdas.as_slice() {
            if child_of_kind(*annotated, "label").is_none() {
                if let Some(literal) = child_of_kind(*annotated, "lambda_literal") {
                    self.trailing.insert(literal.start_byte(), (site, args, recv));
                    self.m.sites[site].lambda_arity = match value_args {
                        None => Some(1),
                        Some(va) => {
                            let list: Vec<Node> = named_children(va).into_iter().filter(|c| c.kind() == "value_argument").collect();
                            let plain = list.iter().all(|a| !children(*a).iter().any(|c| matches!(c.kind(), "=" | "*")));
                            plain.then_some(list.len() + 1)
                        }
                    };
                }
            }
        }
    }

    /// the receiver chain for the trailing lambda of a call with callee `callee`: the receiver of
    /// `e.f`/`e?.f`, or the only value argument of `with(e)`.
    fn lambda_receiver(&self, callee: Node, suffix: Option<Node>) -> Option<Vec<Link>> {
        match callee.kind() {
            "navigation_expression" => {
                let kids = named_children(callee);
                let sfx = kids.get(1)?;
                child_of_kind(*sfx, "simple_identifier")?;
                self.chain(kids[0])
            }
            "simple_identifier" if self.text(callee) == "with" => {
                let va = suffix.and_then(|s| child_of_kind(s, "value_arguments"))?;
                let list: Vec<Node> = named_children(va).into_iter().filter(|c| c.kind() == "value_argument").collect();
                let [arg] = list.as_slice() else { return None };
                if children(*arg).iter().any(|c| matches!(c.kind(), "=" | "*")) {
                    return None;
                }
                let e = named_children(*arg).into_iter().find(|c| c.kind() != "annotation")?;
                self.chain(e)
            }
            _ => None,
        }
    }

    /// the links of a receiver expression (None: another form or more than MAX_CHAIN links).
    fn chain(&self, n: Node) -> Option<Vec<Link>> {
        let link = |name: String, call: bool| Link { name, call, local: false, ty: None, this: false, param: None };
        let out = match n.kind() {
            "simple_identifier" => {
                let name = self.text(n);
                let local = self.is_local_name(&name) || self.local_fun(&name).is_some();
                let ty = if local { self.local_type(&name) } else { None };
                let param = if local { self.lambda_param(&name) } else { None };
                vec![Link { name, call: false, local, ty, this: false, param }]
            }
            "this_expression" => {
                if named_children(n).iter().any(|c| c.kind() != "line_comment") || self.text(n).trim() != "this" {
                    return None;
                }
                vec![Link { name: "this".into(), call: false, local: false, ty: None, this: true, param: None }]
            }
            "navigation_expression" => {
                let kids = named_children(n);
                let sfx = kids.get(1)?;
                let op = children(*sfx).into_iter().next()?;
                if !matches!(op.kind(), "." | "?.") {
                    return None;
                }
                let id = child_of_kind(*sfx, "simple_identifier")?;
                let mut v = self.chain(kids[0])?;
                v.push(link(self.text(id), false));
                v
            }
            "call_expression" => {
                let kids = named_children(n);
                let mut callee = *kids.first()?;
                let sfx = *kids.get(1)?;
                if sfx.kind() != "call_suffix" {
                    return None;
                }
                // `f(x) { … }`: call(call(f, (x)), { … })
                if callee.kind() == "call_expression" && named_children(sfx).iter().all(|c| c.kind() == "annotated_lambda") {
                    let inner = named_children(callee);
                    if inner.get(1).is_some_and(|s| s.kind() == "call_suffix" && !named_children(*s).iter().any(|c| c.kind() == "annotated_lambda")) {
                        callee = inner[0];
                    }
                }
                match callee.kind() {
                    "simple_identifier" => {
                        let name = self.text(callee);
                        let local = self.is_local_name(&name) || self.local_fun(&name).is_some();
                        vec![Link { name, call: true, local, ty: None, this: false, param: None }]
                    }
                    "navigation_expression" => {
                        let ck = named_children(callee);
                        let csfx = ck.get(1)?;
                        let op = children(*csfx).into_iter().next()?;
                        if !matches!(op.kind(), "." | "?.") {
                            return None;
                        }
                        let id = child_of_kind(*csfx, "simple_identifier")?;
                        let mut v = self.chain(ck[0])?;
                        v.push(link(self.text(id), true));
                        v
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        (out.len() <= MAX_CHAIN).then_some(out)
    }

    fn call_site(&mut self, callee: Node, n: Node, owner: Option<usize>, lambda: bool) {
        match callee.kind() {
            "simple_identifier" => {
                let name = self.text(callee);
                let (local_fun, shadowed) = self.local_lookup(&name);
                self.m.sites.push(self.site("call", name, Receiver::None, n, owner, lambda, local_fun, shadowed));
            }
            "navigation_expression" => {
                let kids = named_children(callee);
                let suffix = kids.get(1).copied();
                let id = suffix.and_then(|s| child_of_kind(s, "simple_identifier"));
                match id {
                    Some(id) => {
                        let receiver = self.receiver(kids[0]);
                        let shadowed = matches!(&receiver, Receiver::Path { names } if self.is_local_name(&names[0]));
                        // the receiver is a parameter of a lambda literal
                        let param = match &receiver {
                            Receiver::Path { names } if shadowed => self.lambda_param(&names[0]),
                            _ => None,
                        };
                        let name = self.text(id);
                        let mut site = self.site("call", name, receiver, n, owner, lambda, None, shadowed);
                        // in a chain over several lines, the line of the called name
                        site.line = id.start_position().row + 1;
                        site.param = param;
                        self.m.sites.push(site);
                        self.expr(kids[0], owner, lambda);
                    }
                    None => self.expr(callee, owner, lambda),
                }
            }
            _ => self.expr(callee, owner, lambda),
        }
    }

    fn suffix(&mut self, s: Node, owner: Option<usize>, lambda: bool) {
        for c in named_children(s) {
            self.expr(c, owner, lambda);
        }
    }

    /// a new lambda (or anonymous function, object literal) around what follows.
    fn enter_lambda(&mut self, n: Node, object: bool) -> Option<usize> {
        let (call, args, recv) = match self.trailing.get(&n.start_byte()) {
            Some((site, args, recv)) if !object => (Some(self.m.sites[*site].clone()), *args, recv.clone()),
            _ => (None, false, None),
        };
        self.m.lambdas.push(Lambda { parent: self.lambda, call, args, object, recv, params: None });
        let outer = self.lambda;
        self.lambda = Some(self.m.lambdas.len() - 1);
        outer
    }

    fn lambda(&mut self, n: Node, owner: Option<usize>) {
        let outer = self.enter_lambda(n, n.kind() != "lambda_literal");
        self.lambda_body(n, owner);
        self.lambda = outer;
    }

    fn lambda_body(&mut self, n: Node, owner: Option<usize>) {
        self.scopes.push(Scope::default());
        // the lambda literal being read (its index) binds `it` or its explicit parameters
        let literal = (n.kind() == "lambda_literal").then_some(self.lambda).flatten();
        if n.kind() == "lambda_literal" {
            self.declare_name("it".into());
            if let Some(li) = literal {
                if child_of_kind(n, "lambda_parameters").is_none() {
                    if let Some(s) = self.scopes.last_mut() {
                        s.params.insert("it".into(), (li, 0));
                    }
                }
            }
        }
        for c in named_children(n) {
            match c.kind() {
                "lambda_parameters" => {
                    let mut params = Vec::new();
                    for p in named_children(c) {
                        let position = params.len();
                        if p.kind() == "variable_declaration" {
                            if let Some((name, ty)) = self.typed_name(p) {
                                self.declare_typed(name.clone(), ty.clone());
                                if let (Some(li), Some(s)) = (literal, self.scopes.last_mut()) {
                                    s.params.insert(name, (li, position));
                                }
                                params.push(LambdaParam { ty, destructured: false });
                                continue;
                            }
                        }
                        let mut ids = Vec::new();
                        collect_ids(p, &mut ids);
                        for id in ids {
                            let name = self.text(id);
                            self.declare_name(name);
                        }
                        params.push(LambdaParam { ty: None, destructured: true });
                    }
                    if let Some(li) = literal {
                        self.m.lambdas[li].params = Some(params);
                    }
                }
                "statements" => {
                    for s in named_children(c) {
                        self.decl_or_stmt(s, owner, true, true);
                    }
                }
                _ => self.expr(c, owner, true),
            }
        }
        self.scopes.pop();
    }

    fn expr(&mut self, n: Node, owner: Option<usize>, lambda: bool) {
        match n.kind() {
            "call_expression" => self.call(n, owner, lambda),
            "infix_expression" => {
                // `a f b`; `b` may be an anonymous node (`null`, `true`).
                let kids = named_children(n);
                if kids.len() >= 2 && kids[1].kind() == "simple_identifier" {
                    let name = self.text(kids[1]);
                    let mut site = self.site("infix", name, Receiver::Expr, n, owner, lambda, None, false);
                    site.line = kids[1].start_position().row + 1;
                    self.m.sites.push(site);
                    self.expr(kids[0], owner, lambda);
                    for &c in &kids[2..] {
                        self.expr(c, owner, lambda);
                    }
                } else {
                    for c in kids {
                        self.expr(c, owner, lambda);
                    }
                }
            }
            "callable_reference" => {
                let kids = named_children(n);
                if let Some(id) = kids.iter().rev().find(|c| c.kind() == "simple_identifier") {
                    let receiver = match kids.first() {
                        Some(t) if t.kind() == "type_identifier" || t.kind() == "user_type" => Receiver::Path { names: vec![self.text(*t)] },
                        Some(t) if t.kind() != "simple_identifier" => Receiver::Expr,
                        _ => Receiver::None,
                    };
                    let name = self.text(*id);
                    let local_fun = if receiver == Receiver::None { self.local_fun(&name) } else { None };
                    self.m.sites.push(self.site("reference", name, receiver, n, owner, lambda, local_fun, false));
                }
            }
            "lambda_literal" | "anonymous_function" => self.lambda(n, owner),
            "object_literal" => {
                let outer = self.enter_lambda(n, true);
                for c in named_children(n) {
                    match c.kind() {
                        "delegation_specifier" => {
                            self.super_of(c, owner, true);
                        }
                        "class_body" => {
                            self.scopes.push(Scope::default());
                            let first = self.m.decls.len();
                            for x in named_children(c) {
                                self.decl_or_stmt(x, owner, false, true);
                            }
                            // the object's own member functions inside a function body
                            let in_function = owner.is_some_and(|o| self.m.decls[o].kind == "function");
                            for d in &mut self.m.decls[first..] {
                                if in_function && d.parent == owner && d.kind == "function" {
                                    d.object_member = true;
                                }
                            }
                            self.scopes.pop();
                        }
                        _ => {}
                    }
                }
                self.lambda = outer;
            }
            "function_declaration" | "class_declaration" | "object_declaration" | "property_declaration" => self.decl_or_stmt(n, owner, true, lambda),
            "statements" | "control_structure_body" => {
                self.scopes.push(Scope::default());
                for c in named_children(n) {
                    self.decl_or_stmt(c, owner, true, lambda);
                }
                self.scopes.pop();
            }
            "for_statement" => {
                self.scopes.push(Scope::default());
                for c in named_children(n) {
                    match c.kind() {
                        "variable_declaration" if self.typed_name(c).is_some() => {
                            let (name, ty) = self.typed_name(c).unwrap();
                            self.declare_typed(name, ty);
                        }
                        "variable_declaration" | "multi_variable_declaration" => {
                            let mut ids = Vec::new();
                            collect_ids(c, &mut ids);
                            for id in ids {
                                let name = self.text(id);
                                self.declare_name(name);
                            }
                        }
                        _ => self.expr(c, owner, lambda),
                    }
                }
                self.scopes.pop();
            }
            "catch_block" => {
                self.scopes.push(Scope::default());
                for c in named_children(n) {
                    if c.kind() == "simple_identifier" {
                        let name = self.text(c);
                        self.declare_name(name);
                    } else {
                        self.expr(c, owner, lambda);
                    }
                }
                self.scopes.pop();
            }
            "when_subject" => {
                for c in named_children(n) {
                    if c.kind() == "variable_declaration" {
                        let mut ids = Vec::new();
                        collect_ids(c, &mut ids);
                        for id in ids {
                            let name = self.text(id);
                            self.declare_name(name);
                        }
                    } else {
                        self.expr(c, owner, lambda);
                    }
                }
            }
            "user_type" | "type_arguments" | "nullable_type" | "function_type" => {}
            _ => {
                for c in named_children(n) {
                    self.expr(c, owner, lambda);
                }
            }
        }
    }
}

fn collect_ids<'t>(n: Node<'t>, out: &mut Vec<Node<'t>>) {
    if n.kind() == "simple_identifier" {
        out.push(n);
        return;
    }
    if matches!(n.kind(), "user_type" | "nullable_type" | "function_type") {
        return;
    }
    for c in named_children(n) {
        collect_ids(c, out);
    }
}

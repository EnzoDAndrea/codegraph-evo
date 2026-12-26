// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the modules, structure
//! items, values and value sites of one OCaml file, with the lexical scope of every site.
//!
//! A unit (`.ml`) or interface (`.mli`) is module 0. Structure items are kept in source
//! order per module (values, opens, includes, module definitions) so that the cross-file
//! resolver (`ocaml_bindings`) can walk the scope of a site from the inside out, as the
//! compiler does. Expression-level scopes (local binders, `let open`, `M.( … )`,
//! `let module`) form a tree; a site records the innermost one.

use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use serde::Serialize;
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Debug, Clone, Serialize)]
pub struct Module {
    pub name: String,
    pub parent: Option<usize>,
    /// unit | interface | module | signature | functor | alias | functor_application |
    /// unpack | module_type | other
    pub kind: &'static str,
    /// Path of an alias, or of the functor of an application.
    pub target: Option<Vec<String>>,
    /// Functor parameters (module names in scope in the body).
    pub params: Vec<String>,
    /// The item of the parent that defines the module.
    pub item: Option<usize>,
    /// Defined with a signature constraint (`module M : S = …`, `(M : S)`): the names it
    /// exports are not known from its structure.
    pub constrained: bool,
    /// a module of a signature declared with a module type that is not
    /// `sig … end`, an alias or a module type of the file (`module M : A.S`): its contents are
    /// not known.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub opaque: bool,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Value {
    pub name: String,
    pub module: usize,
    /// value | val | external
    pub kind: &'static str,
    /// Defined in `open struct … end`: visible in the rest of the module, not exported.
    pub hidden: bool,
    /// A simple binder (`f`, `( + )`): a Function; pattern variables are not.
    pub simple: bool,
    pub params: usize,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    pub item: usize,
    #[serde(skip)]
    pub complexity: Option<ComplexityMetrics>,
}

/// A class of a structure: its instance variables and the classes it inherits (paths;
/// None when the inherited class expression is not a path).
#[derive(Debug, Clone, Serialize)]
pub struct Class {
    pub name: String,
    pub module: usize,
    /// None when the body is not an object expression (its variables are not known).
    pub instance: Option<Vec<String>>,
    pub inherits: Vec<Option<Vec<String>>>,
    /// the methods its object expression defines
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<MethodDef>,
}

/// `method m … = …` of a class.
#[derive(Debug, Clone, Serialize)]
pub struct MethodDef {
    pub name: String,
    #[serde(skip)]
    pub line_start: usize,
    #[serde(skip)]
    pub line_end: usize,
    #[serde(skip)]
    pub signature: String,
}

/// the object of `o#m`: a class by its path, or the class whose body the call stands in (`self#m`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Object {
    Class(Vec<String>),
    Own(usize),
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemKind {
    Value { value: usize },
    Open { path: Option<Vec<String>> },
    /// `include M` (path), `include struct … end` (inline: its items are the module's own)
    /// or another module expression (not known).
    Include { path: Option<Vec<String>>, inline: bool },
    Module { defines: usize },
    Class { class: usize },
    /// `include S` in a signature, `S` a module type name (`S with …` included).
    IncludeType { name: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub module: usize,
    #[serde(flatten)]
    pub kind: ItemKind,
    /// Bindings of one `let … and …`; `rec` makes them visible to each other.
    pub group: usize,
    pub rec: bool,
    /// First line of the structure or signature item.
    pub line: usize,
    /// the `ppx_optcomp` branches the item is in, outermost first: [group, branch, line of the
    /// directive that opens the branch].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cond: Vec<[usize; 3]>,
    /// an open of a structure included or opened inline is visible up to this item
    /// (the last of the structure).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScopeKind {
    /// Local value binders.
    Locals { names: Vec<String> },
    /// `let open M in`, `M.( … )`.
    Open { path: Option<Vec<String>> },
    /// `let module M = … in`, first-class module patterns; `target` for an alias
    /// `let module M = A.B in`.
    LocalModule { name: String, target: Option<Vec<String>> },
    /// Instance variables of an object (and the class parameters): not values (no
    /// sites). The ancestors' instance variables come from the inherited classes, which
    /// the resolver looks up (A-OCAML-4).
    Instance { names: Vec<String>, ancestors: Vec<Option<Vec<String>>> },
}

#[derive(Debug, Clone, Serialize)]
pub struct Scope {
    pub parent: Option<usize>,
    #[serde(flatten)]
    pub kind: ScopeKind,
}

#[derive(Debug, Clone, Serialize)]
pub struct Site {
    pub name: String,
    /// Module qualifiers as written (`M.N.x` → [M, N]).
    pub qualifier: Vec<String>,
    /// apply | infix | reference | letop
    pub kind: &'static str,
    pub args: usize,
    pub line: usize,
    pub col: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    /// The innermost structure-level simple value containing the site.
    pub caller: Option<usize>,
    pub module: usize,
    /// The structure item of `module` containing the site.
    pub item: usize,
    pub scope: Option<usize>,
    /// kind `method`: the object, when the source writes its class
    pub object: Option<Object>,
}

/// a type definition (`type t = …`) of a structure or signature. Not part of the serialized file model:
/// types are never value resolution targets.
#[derive(Debug, Clone, Serialize)]
pub struct TypeDecl {
    pub name: String,
    pub module: usize,
    /// alias | variant | record | abstract | extensible | external
    pub kind: &'static str,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Model {
    #[serde(skip)]
    pub types: Vec<TypeDecl>,
    pub interface: bool,
    pub modules: Vec<Module>,
    pub values: Vec<Value>,
    pub items: Vec<Item>,
    pub scopes: Vec<Scope>,
    pub classes: Vec<Class>,
    #[serde(skip)]
    pub sites: Vec<Site>,
}

fn field<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    node.child_by_field_name(name)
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
    // a node ending at column 0 ends on the previous line
    if end.column == 0 && end.row > node.start_position().row { end.row } else { end.row + 1 }
}

struct Builder<'s> {
    source: &'s [u8],
    model: Model,
    group: usize,
    /// Current structure-level context while walking expressions.
    caller: Option<usize>,
    module: usize,
    item: usize,
    scope: Option<usize>,
    hidden: bool,
    /// the class being walked
    class: Option<usize>,
    /// Parameters of the class being walked.
    class_params: Vec<String>,
    /// Line of the structure or signature item being walked.
    item_line: usize,
    /// the open `ppx_optcomp` branches ([group, branch, directive line]) and the groups seen.
    cond: Vec<[usize; 3]>,
    cond_groups: usize,
}

pub fn analyze(root: Node, source: &[u8], interface: bool) -> Model {
    let mut b = Builder { source, model: Model { interface, ..Model::default() }, group: 0, caller: None, module: 0, item: 0, scope: None, hidden: false, class: None, class_params: Vec::new(), item_line: 1, cond: Vec::new(), cond_groups: 0 };
    b.model.modules.push(Module {
        name: String::new(),
        parent: None,
        kind: if interface { "interface" } else { "unit" },
        target: None,
        params: Vec::new(),
        item: None,
        constrained: false,
        opaque: false,
        line_start: 1,
        line_end: end_line(root).max(1),
    });
    if interface {
        b.signature(root, 0);
    } else {
        b.structure(root, 0);
    }
    b.model
}

impl<'s> Builder<'s> {
    fn text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    fn push_item(&mut self, module: usize, kind: ItemKind, rec: bool) -> usize {
        self.model.items.push(Item { module, kind, group: self.group, rec, line: self.item_line, cond: self.cond.clone(), until: None });
        self.model.items.len() - 1
    }

    fn push_scope(&mut self, kind: ScopeKind) -> Option<usize> {
        let saved = self.scope;
        self.model.scopes.push(Scope { parent: saved, kind });
        self.scope = Some(self.model.scopes.len() - 1);
        saved
    }

    /// Components of a module path (`A.B` → [A, B]); None for other module expressions.
    fn module_path(&self, node: Node) -> Option<Vec<String>> {
        match node.kind() {
            "module_path" | "extended_module_path" | "module_type_path" => {
                let mut parts = Vec::new();
                for child in named(node) {
                    match child.kind() {
                        "module_name" | "module_type_name" => parts.push(self.text(child)),
                        "module_path" | "extended_module_path" => parts.extend(self.module_path(child)?),
                        _ => return None,
                    }
                }
                Some(parts)
            }
            "module_name" => Some(vec![self.text(node)]),
            "parenthesized_module_expression" => named(node).into_iter().next().and_then(|n| self.module_path(n)),
            // `(M : S)` exports what S declares: not a path of the model
            _ => None,
        }
    }

    // ---------------- structures ----------------

    fn structure(&mut self, node: Node, module: usize) {
        for child in named(node) {
            self.structure_item(child, module);
        }
    }

    /// a structure included or opened inline (`include struct … end`): its items join
    /// the module, its opens are visible only inside it.
    fn local_structure(&mut self, node: Node, module: usize) {
        let first = self.model.items.len();
        self.structure(node, module);
        let last = self.model.items.len();
        for i in first..last {
            if self.model.items[i].module == module && matches!(self.model.items[i].kind, ItemKind::Open { .. }) && self.model.items[i].until.is_none() {
                self.model.items[i].until = Some(last - 1);
            }
        }
    }

    /// a `ppx_optcomp` directive (`[%%if …]`, `[%%elif …]`, `[%%else]`, `[%%endif]`) opens,
    /// switches or closes a branch; true when `node` is one.
    fn optcomp_directive(&mut self, node: Node) -> bool {
        if node.kind() != "item_extension" {
            return false;
        }
        let Some(id) = named(node).into_iter().find(|n| n.kind() == "attribute_id") else { return false };
        let at = line(node);
        match self.text(id).as_str() {
            "if" => {
                self.cond_groups += 1;
                self.cond.push([self.cond_groups, 0, at]);
            }
            "elif" | "else" => match self.cond.last_mut() {
                Some(top) => *top = [top[0], top[1] + 1, at],
                None => return false,
            },
            "endif" => {
                if self.cond.pop().is_none() {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }

    fn structure_item(&mut self, node: Node, module: usize) {
        self.item_line = line(node);
        if self.optcomp_directive(node) {
            return;
        }
        match node.kind() {
            "value_definition" => self.value_definition(node, module),
            "external" => {
                if let Some(name) = named(node).into_iter().find(|n| matches!(n.kind(), "value_name" | "parenthesized_operator")) {
                    self.group += 1;
                    let item = self.model.items.len();
                    let value = self.push_value(self.binder_name(name), module, "external", true, 0, node, item);
                    self.push_item(module, ItemKind::Value { value }, false);
                }
            }
            "open_module" => {
                let path = field(node, "module").and_then(|m| self.module_path(m));
                match field(node, "module").and_then(|m| self.inline_structure(m)) {
                    Some(s) => {
                        // `open struct … end`: values of the module that it does not export
                        let saved = self.hidden;
                        self.hidden = true;
                        self.local_structure(s, module);
                        self.hidden = saved;
                    }
                    None => {
                        self.push_item(module, ItemKind::Open { path }, false);
                    }
                }
            }
            "include_module" => {
                let Some(target) = field(node, "module") else { return };
                let inline = self.inline_structure(target);
                let path = if inline.is_some() { None } else { self.module_path(target) };
                let item = self.push_item(module, ItemKind::Include { path, inline: inline.is_some() }, false);
                match inline {
                    Some(s) => self.local_structure(s, module),
                    None => self.module_expression_sites(target, module, item),
                }
            }
            "module_definition" => {
                let recursive = named(node).len() > 1 || self.text(node).trim_start().starts_with("module rec");
                // the bindings of `module rec … and …` see each other (one group, kept while
                // their bodies add their own groups)
                self.group += 1;
                let group = self.group;
                for binding in named(node).into_iter().filter(|n| n.kind() == "module_binding") {
                    self.group = group;
                    self.module_binding(binding, module, recursive);
                }
            }
            "module_type_definition" => self.module_type_definition(node, module),
            "type_definition" => self.type_definition(node, module),
            "class_definition" => {
                // a class: its instance variables and ancestors (A-OCAML-4); its body is
                // expressions of the module
                for binding in named(node).into_iter().filter(|n| n.kind() == "class_binding") {
                    let Some(name) = named(binding).into_iter().find(|n| n.kind() == "class_name") else { continue };
                    let name = self.text(name);
                    let body = field(binding, "body");
                    let (instance, inherits) = match body.and_then(|b| self.class_object(b)) {
                        Some(object) => {
                            let (vars, ancestors) = self.object_members(object);
                            (Some(vars), ancestors)
                        }
                        // `class c = [t] d`: an alias of another class
                        None => match body.filter(|b| matches!(b.kind(), "class_path" | "class_application")).and_then(|b| self.class_path(b)) {
                            Some(path) => (Some(Vec::new()), vec![Some(path)]),
                            None => (None, Vec::new()),
                        },
                    };
                    let methods = body.and_then(|b| self.class_object(b)).map(named).unwrap_or_default().into_iter()
                        .filter(|m| m.kind() == "method_definition" && field(*m, "body").is_some())
                        .filter_map(|m| {
                            let name = named(m).into_iter().find(|n| n.kind() == "method_name")?;
                            let signature = self.text(m).lines().next().unwrap_or("").trim().to_owned();
                            Some(MethodDef { name: self.text(name), line_start: line(m), line_end: m.end_position().row + 1, signature })
                        })
                        .collect();
                    self.model.classes.push(Class { name, module, instance, inherits, methods });
                    let class = self.model.classes.len() - 1;
                    self.group += 1;
                    let item = self.push_item(module, ItemKind::Class { class }, false);
                    self.items_context(module, item, None, |b| {
                        let outer = b.class.replace(class);
                        b.class_binding(binding);
                        b.class = outer;
                    });
                }
            }
            "class_type_definition" => {}
            // a toplevel expression (`;;` / bare expression)
            kind if kind.ends_with("expression") || kind == "expression_item" => {
                let item = self.push_item(module, ItemKind::Include { path: None, inline: true }, false);
                self.items_context(module, item, None, |b| b.expression(node));
            }
            _ => {}
        }
    }

    /// Structure of `include struct … end` (through constraints).
    fn inline_structure<'t>(&self, node: Node<'t>) -> Option<Node<'t>> {
        match node.kind() {
            "structure" => Some(node),
            "typed_module_expression" | "parenthesized_module_expression" => named(node).into_iter().next().and_then(|n| self.inline_structure(n)),
            _ => None,
        }
    }

    fn push_module(&mut self, name: String, parent: Option<usize>, kind: &'static str, node: Node) -> usize {
        self.model.modules.push(Module { name, parent, kind, target: None, params: Vec::new(), item: None, constrained: false, opaque: false, line_start: line(node), line_end: end_line(node) });
        self.model.modules.len() - 1
    }

    fn module_binding(&mut self, node: Node, parent: usize, recursive: bool) {
        let Some(name) = named(node).into_iter().find(|n| n.kind() == "module_name") else { return };
        let name = self.text(name);
        let params: Vec<Node> = named(node).into_iter().filter(|n| n.kind() == "module_parameter").collect();
        let body = field(node, "body");
        let id = self.push_module(name, Some(parent), "module", node);
        // each binding of `module rec … and …` is an item at its own line (not the last line of the previous
        // binding's signature)
        self.item_line = line(node);
        let item = self.push_item(parent, ItemKind::Module { defines: id }, recursive);
        self.model.modules[id].item = Some(item);
        for p in &params {
            if let Some(n) = named(*p).into_iter().find(|n| n.kind() == "module_name") {
                let n = self.text(n);
                self.model.modules[id].params.push(n);
            }
        }
        if !params.is_empty() {
            self.model.modules[id].kind = "functor";
        }
        if field(node, "module_type").is_some() {
            self.model.modules[id].constrained = true;
        }
        let Some(body) = body else {
            // `module M : S` in a structure is not valid; in a signature handled elsewhere
            return;
        };
        self.module_body(body, id, item, !params.is_empty());
    }

    /// The module expression defining module `id`.
    fn module_body(&mut self, body: Node, id: usize, item: usize, functor: bool) {
        match body.kind() {
            "structure" => self.structure(body, id),
            "typed_module_expression" | "parenthesized_module_expression" => {
                if body.kind() == "typed_module_expression" {
                    self.model.modules[id].constrained = true;
                }
                if let Some(inner) = field(body, "module").or_else(|| named(body).into_iter().next()) {
                    self.module_body(inner, id, item, functor)
                }
            }
            "functor" => {
                self.model.modules[id].kind = "functor";
                for p in named(body).into_iter().filter(|n| n.kind() == "module_parameter") {
                    if let Some(n) = named(p).into_iter().find(|n| n.kind() == "module_name") {
                        let n = self.text(n);
                        self.model.modules[id].params.push(n);
                    }
                }
                if let Some(inner) = field(body, "body") {
                    self.module_body(inner, id, item, true)
                }
            }
            "module_path" | "module_name" => {
                if !functor {
                    self.model.modules[id].kind = "alias";
                }
                self.model.modules[id].target = self.module_path(body);
            }
            "module_application" => {
                if !functor {
                    self.model.modules[id].kind = "functor_application";
                }
                self.model.modules[id].target = field(body, "functor").and_then(|f| self.module_path(f));
                let parent = self.model.modules[id].parent.unwrap_or(0);
                self.module_expression_sites(body, parent, item);
            }
            "packed_module" => {
                if !functor {
                    self.model.modules[id].kind = "unpack";
                }
                let parent = self.model.modules[id].parent.unwrap_or(0);
                self.module_expression_sites(body, parent, item);
            }
            _ => {
                if !functor {
                    self.model.modules[id].kind = "other";
                }
            }
        }
    }

    /// Sites inside a module expression that is not a structure of the model (functor
    /// arguments, `(val e)`): anonymous structures bind their values locally.
    fn module_expression_sites(&mut self, node: Node, module: usize, item: usize) {
        self.items_context(module, item, None, |b| b.module_expression_walk(node));
    }

    fn module_expression_walk(&mut self, node: Node) {
        match node.kind() {
            "structure" => {
                let saved = self.scope;
                for child in named(node) {
                    self.local_structure_item(child);
                }
                self.scope = saved;
            }
            "packed_module" => self.expression(node),
            _ => {
                for child in named(node) {
                    self.module_expression_walk(child);
                }
            }
        }
    }

    /// An item of a structure that is not modelled (anonymous, `let module`): values bind
    /// locally for the following items.
    fn local_structure_item(&mut self, node: Node) {
        match node.kind() {
            "value_definition" => {
                let rec = self.is_rec(node);
                let bindings: Vec<Node> = named(node).into_iter().filter(|n| n.kind() == "let_binding").collect();
                let mut names = Vec::new();
                for b in &bindings {
                    if let Some(p) = field(*b, "pattern") {
                        self.binders(p, &mut names);
                    }
                }
                if rec {
                    self.push_scope(ScopeKind::Locals { names: names.clone() });
                }
                for b in &bindings {
                    self.let_binding_body(*b);
                }
                if !rec {
                    self.push_scope(ScopeKind::Locals { names });
                }
            }
            "open_module" => {
                let path = field(node, "module").and_then(|m| self.module_path(m));
                self.push_scope(ScopeKind::Open { path });
            }
            "include_module" => {
                // an included module brings unknown names: treated as an unknown open
                if let Some(target) = field(node, "module") {
                    self.module_expression_walk(target);
                }
                self.push_scope(ScopeKind::Open { path: None });
            }
            "module_definition" => {
                for binding in named(node).into_iter().filter(|n| n.kind() == "module_binding") {
                    if let Some(body) = field(binding, "body") {
                        self.module_expression_walk(body);
                    }
                    if let Some(name) = named(binding).into_iter().find(|n| n.kind() == "module_name") {
                        let name = self.text(name);
                        self.push_scope(ScopeKind::LocalModule { name, target: None });
                    }
                }
            }
            "external" => {
                if let Some(name) = named(node).into_iter().find(|n| matches!(n.kind(), "value_name" | "parenthesized_operator")) {
                    let name = self.binder_name(name);
                    self.push_scope(ScopeKind::Locals { names: vec![name] });
                }
            }
            kind if kind.ends_with("expression") || kind == "expression_item" => self.expression(node),
            _ => {}
        }
    }

    fn is_rec(&self, node: Node) -> bool {
        let mut cursor = node.walk();
        let found = node.children(&mut cursor).any(|c| c.kind() == "rec");
        found
    }

    fn value_definition(&mut self, node: Node, module: usize) {
        let rec = self.is_rec(node);
        self.group += 1;
        let bindings: Vec<Node> = named(node).into_iter().filter(|n| n.kind() == "let_binding").collect();
        // a binding starts at its `let`/`and` keyword, as the compiler locates it
        let mut keyword_lines = HashMap::new();
        {
            let mut cursor = node.walk();
            let mut keyword = line(node);
            for child in node.children(&mut cursor) {
                match child.kind() {
                    "let" | "and" => keyword = line(child),
                    "let_binding" => {
                        keyword_lines.insert(child.id(), keyword);
                    }
                    _ => {}
                }
            }
        }
        let mut items = Vec::new();
        for binding in &bindings {
            let Some(pattern) = field(*binding, "pattern") else { continue };
            let binder = self.simple_binder(pattern);
            let simple = binder.is_some();
            let mut names = Vec::new();
            match binder {
                Some(b) => names.push(self.binder_name(b)),
                None => self.binders(pattern, &mut names),
            }
            // `_` binds nothing
            names.retain(|n| n != "_");
            let params = self.params(*binding);
            let mut first = None;
            for name in names {
                let item = self.model.items.len();
                let value = self.push_value(name, module, "value", simple, params, *binding, item);
                if let Some(&l) = keyword_lines.get(&binding.id()) {
                    self.model.values[value].line_start = l;
                }
                self.push_item(module, ItemKind::Value { value }, rec);
                first.get_or_insert(item);
            }
            items.push((*binding, first, simple));
        }
        // bodies: a recursive group sees itself through the items (resolver)
        for (binding, first, simple) in items {
            let item = first.unwrap_or_else(|| self.push_item(module, ItemKind::Include { path: None, inline: true }, rec));
            let caller = if simple { match &self.model.items[item].kind { ItemKind::Value { value } => Some(*value), _ => None } } else { None };
            self.items_context(module, item, caller, |b| b.let_binding_body(binding));
            if let (Some(c), true) = (caller, simple) {
                self.model.values[c].complexity = Some(complexity(binding));
            }
        }
    }

    fn push_value(&mut self, name: String, module: usize, kind: &'static str, simple: bool, params: usize, node: Node, item: usize) -> usize {
        let signature = self.text(node).lines().next().unwrap_or("").trim().to_string();
        self.model.values.push(Value { name, module, kind, hidden: self.hidden, simple, params, line_start: line(node), line_end: end_line(node), signature, item, complexity: None });
        self.model.values.len() - 1
    }

    /// Run `f` with the structure-level context of a site.
    fn items_context(&mut self, module: usize, item: usize, caller: Option<usize>, f: impl FnOnce(&mut Self)) {
        let saved = (self.module, self.item, self.caller, self.scope);
        self.module = module;
        self.item = item;
        if caller.is_some() || self.caller.is_none() {
            self.caller = caller;
        }
        self.scope = None;
        f(self);
        (self.module, self.item, self.caller, self.scope) = saved;
    }

    fn binder_name(&self, node: Node) -> String {
        match node.kind() {
            // `( + )`, `( .!() )`, `( .!()<- )`: the operator without parentheses and blanks
            "parenthesized_operator" => {
                let text = self.text(node);
                let inner = text.trim().strip_prefix('(').and_then(|t| t.strip_suffix(')')).unwrap_or(&text);
                inner.chars().filter(|c| !c.is_whitespace()).collect()
            }
            _ => self.text(node),
        }
    }

    /// The module type name of `S` or `S with …` (not a path into other modules).
    fn module_type_name(&self, node: Node) -> Option<String> {
        match node.kind() {
            "module_type_path" => {
                let parts: Vec<Node> = named(node);
                match parts.as_slice() {
                    [one] if one.kind() == "module_type_name" => Some(self.text(*one)),
                    _ => None,
                }
            }
            "module_type_constraint" => field(node, "module_type").and_then(|t| self.module_type_name(t)),
            _ => None,
        }
    }

    /// The binder of a pattern that is one name, through parentheses, type constraints and
    /// attributes (`f`, `( + )`, `(x : t)`, `(x[@a])`), as the compiler's `Tpat_var`.
    fn simple_binder<'t>(&self, pattern: Node<'t>) -> Option<Node<'t>> {
        match pattern.kind() {
            "value_name" | "parenthesized_operator" => Some(pattern),
            "parenthesized_pattern" | "typed_pattern" => {
                let inner = field(pattern, "pattern").or_else(|| named(pattern).into_iter().find(|n| !n.kind().contains("type") && !n.kind().contains("attribute")))?;
                self.simple_binder(inner)
            }
            _ => None,
        }
    }

    /// Parameters of a let binding: its `parameter` children, then the parameters of a
    /// leading `fun`.
    fn params(&self, binding: Node) -> usize {
        let mut count = named(binding).iter().filter(|n| n.kind() == "parameter").count();
        let mut body = field(binding, "body");
        while let Some(b) = body {
            match b.kind() {
                "fun_expression" => {
                    count += named(b).iter().filter(|n| n.kind() == "parameter").count();
                    body = field(b, "body");
                }
                "function_expression" => {
                    count += 1;
                    break;
                }
                _ => break,
            }
        }
        count
    }

    /// Value names a pattern binds.
    fn binders(&self, node: Node, out: &mut Vec<String>) {
        match node.kind() {
            "value_pattern" | "value_name" => {
                let name = self.text(node);
                if name != "_" {
                    out.push(name);
                }
            }
            "parenthesized_operator" => out.push(self.binder_name(node)),
            "field_pattern" => {
                match field(node, "pattern") {
                    Some(p) => self.binders(p, out),
                    None => {
                        // `{ x }` binds the field name
                        if let Some(name) = named(node).into_iter().next().and_then(|f| named(f).into_iter().filter(|n| n.kind() == "field_name").last()) {
                            out.push(self.text(name));
                        }
                    }
                }
            }
            // `(~x, …)`, `(~x:p, …)`, `~(x : t)` in a labeled tuple pattern
            "labeled_tuple_element_pattern" | "labeled_tuple_element_binding_pattern" => match field(node, "pattern") {
                Some(p) => self.binders(p, out),
                None => {
                    if let Some(label) = named(node).into_iter().find(|n| n.kind() == "label_name") {
                        out.push(self.text(label));
                    }
                }
            },
            // a parameter binds its pattern (its default value is an expression)
            "parameter" => {
                if let Some(p) = field(node, "pattern") {
                    self.binders(p, out);
                }
            }
            // types, constructors, labels, attributes, extensions and expressions bind nothing
            "field_path" | "constructor_path" | "label_name" | "attribute" | "item_attribute" | "extension" | "module_name"
            | "polymorphic_variant_pattern" | "value_path" => {}
            kind if kind.ends_with("_expression") => {}
            kind if kind.ends_with("type") || kind.contains("type_") => {}
            _ => {
                for child in named(node) {
                    self.binders(child, out);
                }
            }
        }
    }

    /// First-class module patterns `(module M)` bind module names.
    fn module_binders(&self, node: Node, out: &mut Vec<String>) {
        if node.kind() == "package_pattern" {
            if let Some(n) = named(node).into_iter().find(|n| n.kind() == "module_name") {
                out.push(self.text(n));
            }
            return;
        }
        for child in named(node) {
            self.module_binders(child, out);
        }
    }

    /// Bind the variables of `patterns` for `body`.
    fn with_patterns(&mut self, patterns: &[Node], f: impl FnOnce(&mut Self)) {
        let saved = self.scope;
        let mut names = Vec::new();
        let mut modules = Vec::new();
        for p in patterns {
            self.binders(*p, &mut names);
            self.module_binders(*p, &mut modules);
        }
        for m in modules {
            self.push_scope(ScopeKind::LocalModule { name: m, target: None });
        }
        if !names.is_empty() {
            self.push_scope(ScopeKind::Locals { names });
        }
        f(self);
        self.scope = saved;
    }

    /// Default values and sites inside parameters (and patterns: local opens, defaults).
    fn pattern_expressions(&mut self, node: Node) {
        match node.kind() {
            "parameter" => {
                if let Some(d) = field(node, "default") {
                    self.expression(d);
                }
                if let Some(p) = field(node, "pattern") {
                    self.pattern_expressions(p);
                }
            }
            "local_open_pattern" => {}
            _ => {
                for child in named(node) {
                    if child.kind() != "parameter" && !child.kind().ends_with("expression") {
                        self.pattern_expressions(child);
                    }
                }
            }
        }
    }

    /// The body of a let binding with its parameters bound (parameters see the earlier
    /// ones: defaults are evaluated left to right).
    fn let_binding_body(&mut self, binding: Node) {
        let saved = self.scope;
        for p in named(binding).into_iter().filter(|n| n.kind() == "parameter") {
            self.pattern_expressions(p);
            let mut names = Vec::new();
            let mut modules = Vec::new();
            self.binders(p, &mut names);
            self.module_binders(p, &mut modules);
            for m in modules {
                self.push_scope(ScopeKind::LocalModule { name: m, target: None });
            }
            if !names.is_empty() {
                self.push_scope(ScopeKind::Locals { names });
            }
        }
        if let Some(body) = field(binding, "body") {
            self.expression(body);
        }
        self.scope = saved;
    }

    // ---------------- expressions ----------------

    fn expression_children(&mut self, node: Node) {
        for child in named(node) {
            self.expression(child);
        }
    }

    fn site(&mut self, name: String, qualifier: Vec<String>, kind: &'static str, args: usize, node: Node) {
        if name.is_empty() {
            return;
        }
        if qualifier.is_empty() {
            // an instance variable or `self` (not shadowed by an inner binder or open)
            let mut scope = self.scope;
            while let Some(sc) = scope {
                match &self.model.scopes[sc].kind {
                    ScopeKind::Instance { names, .. } if names.contains(&name) => return,
                    ScopeKind::Locals { names } if names.contains(&name) => break,
                    ScopeKind::Open { .. } => break,
                    _ => {}
                }
                scope = self.model.scopes[sc].parent;
            }
        }
        let p = node.start_position();
        self.model.sites.push(Site {
            name,
            qualifier,
            kind,
            args,
            line: p.row + 1,
            col: p.column,
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
            caller: self.caller,
            module: self.module,
            item: self.item,
            scope: self.scope,
            object: None,
        });
    }

    /// the class of an object, where the source writes it: `new c`, a name bound to it or declared of
    /// it, the `self` of a class.
    fn object_class(&self, node: Node) -> Option<Object> {
        match node.kind() {
            "parenthesized_expression" => named(node).into_iter().next().and_then(|n| self.object_class(n)),
            "new_expression" => named(node).into_iter().find(|c| c.kind() == "class_path").and_then(|c| self.class_path(c)).map(Object::Class),
            // `new c args`
            "application_expression" => field(node, "function").filter(|f| f.kind() == "new_expression").and_then(|f| self.object_class(f)),
            "typed_expression" => field(node, "type").and_then(|t| self.object_type(t)),
            "value_path" if named(node).len() == 1 => self.bound_object(node, &self.text(node)),
            _ => None,
        }
    }

    fn object_type(&self, node: Node) -> Option<Object> {
        if node.kind() != "type_constructor_path" {
            return None;
        }
        let mut parts = Vec::new();
        for child in named(node) {
            match child.kind() {
                "extended_module_path" | "module_path" => parts.extend(self.module_path(child)?),
                _ => parts.push(self.text(child)),
            }
        }
        Some(Object::Class(parts))
    }

    /// The nearest binder of a name around an expression.
    fn bound_object(&self, node: Node, name: &str) -> Option<Object> {
        let mut n = node;
        while let Some(parent) = n.parent() {
            let mut binders: Vec<(Node, Option<Node>)> = Vec::new();
            match parent.kind() {
                "let_expression" if field(parent, "body") == Some(n) => {
                    let bindings = named(parent).into_iter().filter(|d| d.kind() == "value_definition").flat_map(named).filter(|b| b.kind() == "let_binding");
                    binders.extend(bindings.filter_map(|b| Some((field(b, "pattern")?, field(b, "body").filter(|_| !named(b).iter().any(|p| p.kind() == "parameter"))))));
                }
                "let_binding" | "fun_expression" | "method_definition" | "class_binding" | "class_function" => {
                    binders.extend(named(parent).into_iter().filter(|p| p.kind() == "parameter" && p.end_byte() <= n.start_byte()).map(|p| (p, None)));
                }
                "match_case" => binders.extend(field(parent, "pattern").map(|p| (p, None))),
                "for_expression" => binders.extend(field(parent, "name").map(|p| (p, None))),
                "object_expression" => {
                    if field(parent, "self").is_some_and(|s| self.text(s).split([':', ' ', ')']).next().unwrap_or("").trim_start_matches('(') == name) {
                        let mut up = parent.parent();
                        while let Some(u) = up {
                            if u.kind() == "class_binding" {
                                return self.class.map(Object::Own);
                            }
                            if !u.kind().contains("class") {
                                return None;
                            }
                            up = u.parent();
                        }
                    }
                }
                _ => {}
            }
            for (pattern, value) in binders.into_iter().rev() {
                let mut names = Vec::new();
                self.binders(pattern, &mut names);
                if names.iter().any(|x| x == name) {
                    let mut p = pattern;
                    while matches!(p.kind(), "parameter" | "parenthesized_pattern") {
                        p = field(p, "pattern").or_else(|| named(p).into_iter().next())?;
                    }
                    return match (p.kind(), value) {
                        ("typed_pattern", _) => field(p, "type").and_then(|t| self.object_type(t)),
                        ("value_name" | "value_pattern", Some(value)) => self.object_class(value),
                        _ => None,
                    };
                }
            }
            n = parent;
        }
        None
    }

    /// A `value_path`: its qualifiers and name.
    fn value_path(&self, node: Node) -> (Vec<String>, String) {
        let mut qualifier = Vec::new();
        let mut name = String::new();
        for child in named(node) {
            match child.kind() {
                "module_path" | "extended_module_path" => qualifier = self.module_path(child).unwrap_or_default(),
                "value_name" => name = self.text(child),
                "parenthesized_operator" => name = self.binder_name(child),
                _ => {}
            }
        }
        (qualifier, name)
    }

    fn value_site(&mut self, node: Node, kind: &'static str, args: usize) {
        let (qualifier, name) = self.value_path(node);
        self.site(name, qualifier, kind, args, node);
    }

    fn expression(&mut self, node: Node) {
        match node.kind() {
            "value_path" => self.value_site(node, "reference", 0),
            // `o#m`
            "method_invocation" => {
                if let (Some(object), Some(method)) = (field(node, "object"), field(node, "method")) {
                    if let Some(class) = self.object_class(object) {
                        let sites = self.model.sites.len();
                        self.site(self.text(method), Vec::new(), "method", 0, method);
                        if let Some(site) = self.model.sites.get_mut(sites) {
                            site.object = Some(class);
                        }
                    }
                    self.expression(object);
                }
            }
            "application_expression" => {
                let args: Vec<Node> = {
                    let mut c = node.walk();
                    node.children_by_field_name("argument", &mut c).collect()
                };
                // `(f [@attr]) x` applies `f`
                // and `(f : t) x` (a type constraint on the head)
                let function = field(node, "function").map(|f| {
                    let mut f = f;
                    loop {
                        match f.kind() {
                            "parenthesized_expression" => {
                                let inner: Vec<Node> = named(f).into_iter().filter(|n| n.kind() != "attribute").collect();
                                match inner.as_slice() {
                                    [one] => f = *one,
                                    _ => break,
                                }
                            }
                            "typed_expression" => match field(f, "expression") {
                                Some(e) => f = e,
                                None => break,
                            },
                            _ => break,
                        }
                    }
                    f
                });
                match function {
                    Some(f) if f.kind() == "value_path" => self.value_site(f, "apply", args.len()),
                    Some(f) => self.expression(f),
                    None => {}
                }
                for a in args {
                    self.expression(a);
                }
            }
            "infix_expression" => {
                // `f @@ x` and `x |> f` apply f
                let operator = field(node, "operator").map(|o| self.text(o)).unwrap_or_default();
                match field(node, "left") {
                    Some(f) if operator == "@@" && f.kind() == "value_path" => self.value_site(f, "apply", 1),
                    Some(left) => self.expression(left),
                    None => {}
                }
                if let Some(op) = field(node, "operator") {
                    let name = self.text(op);
                    // `::` is a constructor; `;` is a sequence (not a value)
                    if name != "::" {
                        self.site(name, Vec::new(), "infix", 2, op);
                    }
                }
                match field(node, "right") {
                    Some(f) if operator == "|>" && f.kind() == "value_path" => self.value_site(f, "apply", 1),
                    Some(right) => self.expression(right),
                    None => {}
                }
            }
            "prefix_expression" => {
                // an explicit `~-` is applied even to a literal (only `-1` is a constant)
                if let Some(op) = field(node, "operator") {
                    let name = self.text(op);
                    self.site(name, Vec::new(), "apply", 1, op);
                }
                if let Some(e) = field(node, "expression") {
                    self.expression(e);
                }
            }
            "sign_expression" => {
                // `-1`, `-1.5` are constants, not applications of `~-`
                let literal = field(node, "expression").is_some_and(|e| matches!(e.kind(), "number" | "signed_number"));
                if let Some(op) = field(node, "operator").filter(|_| !literal) {
                    let name = format!("~{}", self.text(op));
                    self.site(name, Vec::new(), "apply", 1, op);
                }
                if let Some(e) = field(node, "expression") {
                    self.expression(e);
                }
            }
            "labeled_tuple_element" => match named(node).into_iter().find(|n| n.kind() != "label_name") {
                Some(e) => self.expression(e),
                None => {
                    // `(~x, …)` stands for `(~x:x, …)`
                    if let Some(label) = named(node).into_iter().find(|n| n.kind() == "label_name") {
                        let name = self.text(label);
                        self.site(name, Vec::new(), "reference", 0, label);
                    }
                }
            },
            "labeled_argument" => match field(node, "expression") {
                Some(e) => self.expression(e),
                None => {
                    // `~x` / `?x` stands for `~x:x`
                    if let Some(label) = named(node).into_iter().find(|n| n.kind() == "label_name") {
                        let name = self.text(label);
                        self.site(name, Vec::new(), "reference", 0, label);
                    }
                }
            },
            "field_expression" => match field(node, "body") {
                Some(b) => self.expression(b),
                None => {
                    // `{ x }` stands for `{ x = x }`
                    if let Some(f) = named(node).into_iter().find(|n| n.kind() == "field_path") {
                        if let Some(name) = named(f).into_iter().filter(|n| n.kind() == "field_name").last() {
                            let text = self.text(name);
                            // `{ M.x }` is `{ M.x = x }`: the compiler places `x` at the path
                            self.site(text, Vec::new(), "reference", 0, f);
                        }
                    }
                }
            },
            "let_expression" => self.let_expression(node),
            "fun_expression" => {
                let saved = self.scope;
                for p in named(node).into_iter().filter(|n| n.kind() == "parameter") {
                    self.pattern_expressions(p);
                    let mut names = Vec::new();
                    let mut modules = Vec::new();
                    self.binders(p, &mut names);
                    self.module_binders(p, &mut modules);
                    for m in modules {
                        self.push_scope(ScopeKind::LocalModule { name: m, target: None });
                    }
                    if !names.is_empty() {
                        self.push_scope(ScopeKind::Locals { names });
                    }
                }
                if let Some(body) = field(node, "body") {
                    self.expression(body);
                }
                self.scope = saved;
            }
            "function_expression" | "match_expression" | "try_expression" => {
                for child in named(node) {
                    if child.kind() == "match_case" {
                        self.match_case(child);
                    } else {
                        self.expression(child);
                    }
                }
            }
            "for_expression" => {
                for child in named(node) {
                    if child.kind() != "do_clause" && child.kind() != "value_pattern" {
                        self.expression(child);
                    }
                }
                let var: Vec<Node> = field(node, "name").into_iter().collect();
                let body: Vec<Node> = named(node).into_iter().filter(|n| n.kind() == "do_clause").collect();
                self.with_patterns(&var, |b| {
                    for d in body {
                        b.expression_children(d);
                    }
                });
            }
            "let_open_expression" => {
                let open = named(node).into_iter().find(|n| n.kind() == "open_module");
                let module = open.and_then(|o| field(o, "module"));
                if let Some(structure) = module.and_then(|m| self.inline_structure(m)) {
                    // `let open struct … end in e`: its values are local to `e`
                    let saved = self.scope;
                    for item in named(structure) {
                        self.local_structure_item(item);
                    }
                    if let Some(body) = field(node, "body") {
                        self.expression(body);
                    }
                    self.scope = saved;
                    return;
                }
                let path = module.and_then(|m| self.module_path(m));
                let saved = self.push_scope(ScopeKind::Open { path });
                if let Some(body) = field(node, "body") {
                    self.expression(body);
                }
                self.scope = saved;
            }
            "local_open_expression" => {
                let children = named(node);
                let path = children.first().and_then(|m| self.module_path(*m));
                let saved = self.push_scope(ScopeKind::Open { path });
                for child in children.into_iter().skip(1) {
                    self.expression(child);
                }
                self.scope = saved;
            }
            "let_module_expression" => {
                let saved = self.scope;
                if let Some(def) = named(node).into_iter().find(|n| n.kind() == "module_definition") {
                    for binding in named(def).into_iter().filter(|n| n.kind() == "module_binding") {
                        if let Some(body) = field(binding, "body") {
                            self.module_expression_walk(body);
                        }
                        if let Some(name) = named(binding).into_iter().find(|n| n.kind() == "module_name") {
                            let name = self.text(name);
                            self.push_scope(ScopeKind::LocalModule { name, target: None });
                        }
                    }
                }
                if let Some(body) = field(node, "body") {
                    self.expression(body);
                }
                self.scope = saved;
            }
            "object_expression" => self.object_body(node),
            // `(val e : S)`: `e` is an expression
            "packed_module" => {
                if let Some(value) = field(node, "value").or_else(|| named(node).into_iter().find(|n| !n.kind().contains("type"))) {
                    self.expression(value);
                }
            }
            "package_expression" => {
                for child in named(node) {
                    self.module_expression_walk(child);
                }
            }
            // `[%atomic.loc e]` is compiled by OCaml itself (OCaml 5.4)
            "extension" if named(node).first().is_some_and(|id| self.text(*id) == "atomic.loc") => {
                for payload in named(node).into_iter().skip(1) {
                    self.expression_children(payload);
                }
            }
            // attributes and ppx extension payloads are not expressions of the program
            "attribute" | "item_attribute" | "extension" | "quoted_extension" | "item_extension" | "quoted_item_extension" => {}
            // fields, constructors, tags, types, methods and labels are not values
            "field_path" | "constructor_path" | "tag" | "method_name" | "label_name" | "module_path" | "class_path" | "instance_variable_name" => {}
            kind if kind.contains("type") && !kind.starts_with("typed_") => {}
            _ => self.expression_children(node),
        }
    }

    /// The object expression a class expression evaluates to (through `fun`, `let … in`,
    /// constraints and parentheses).
    fn class_object<'t>(&self, node: Node<'t>) -> Option<Node<'t>> {
        match node.kind() {
            "object_expression" => Some(node),
            "let_class_expression" | "class_function" => field(node, "body").and_then(|b| self.class_object(b)),
            kind if kind.contains("class") && (kind.starts_with("typed") || kind.starts_with("parenthesized")) => {
                named(node).into_iter().find_map(|c| self.class_object(c))
            }
            _ => None,
        }
    }

    /// Instance variables and inherited class paths of an object.
    fn object_members(&self, node: Node) -> (Vec<String>, Vec<Option<Vec<String>>>) {
        let mut vars = Vec::new();
        let mut ancestors = Vec::new();
        for child in named(node) {
            match child.kind() {
                "instance_variable_definition" => {
                    if let Some(n) = named(child).into_iter().find(|n| n.kind() == "instance_variable_name") {
                        vars.push(self.text(n));
                    }
                }
                "inheritance_definition" => ancestors.push(field(child, "class").and_then(|c| self.class_path(c))),
                _ => {}
            }
        }
        (vars, ancestors)
    }

    /// The path of an inherited class (`c`, `M.c`, `c args`, `[t] c`).
    fn class_path(&self, node: Node) -> Option<Vec<String>> {
        match node.kind() {
            "class_path" => {
                let mut parts = Vec::new();
                for child in named(node) {
                    match child.kind() {
                        "module_path" | "extended_module_path" => parts.extend(self.module_path(child)?),
                        "class_name" => parts.push(self.text(child)),
                        _ => {}
                    }
                }
                (!parts.is_empty()).then_some(parts)
            }
            "class_application" => field(node, "class").and_then(|c| self.class_path(c)),
            _ => named(node).into_iter().find(|c| c.kind() == "class_path").and_then(|c| self.class_path(c)),
        }
    }

    /// `class c p = …`: the parameters are local to the body; methods read them as
    /// instance variables (not sites).
    fn class_binding(&mut self, binding: Node) {
        let saved = self.scope;
        let saved_params = std::mem::take(&mut self.class_params);
        for p in named(binding).into_iter().filter(|n| n.kind() == "parameter") {
            self.pattern_expressions(p);
            let mut names = Vec::new();
            self.binders(p, &mut names);
            self.class_params.extend(names.iter().cloned());
            if !names.is_empty() {
                self.push_scope(ScopeKind::Locals { names });
            }
        }
        if let Some(body) = field(binding, "body") {
            self.class_expression(body);
        }
        self.class_params = saved_params;
        self.scope = saved;
    }

    /// A class expression: `let … in` bindings before `object` are, like the parameters,
    /// read by methods as instance variables.
    fn class_expression(&mut self, node: Node) {
        if node.kind() == "let_class_expression" {
            let saved = self.scope;
            if let Some(def) = named(node).into_iter().find(|n| n.kind() == "value_definition") {
                let rec = self.is_rec(def);
                let bindings: Vec<Node> = named(def).into_iter().filter(|n| n.kind() == "let_binding").collect();
                let mut names = Vec::new();
                for b in &bindings {
                    if let Some(p) = field(*b, "pattern") {
                        self.binders(p, &mut names);
                    }
                }
                if rec {
                    self.push_scope(ScopeKind::Locals { names: names.clone() });
                }
                // the bound values are ordinary expressions; an immediate object in them reads the class
                // parameters and `let`s as values (only the class's own object reads them as instance variables)
                let saved_params = std::mem::take(&mut self.class_params);
                for b in &bindings {
                    self.let_binding_body(*b);
                }
                self.class_params = saved_params;
                if !rec {
                    self.push_scope(ScopeKind::Locals { names: names.clone() });
                }
                self.class_params.extend(names);
            }
            if let Some(body) = field(node, "body") {
                self.class_expression(body);
            }
            self.scope = saved;
            return;
        }
        self.expression(node);
    }

    /// An object (or class body): `inherit` arguments and instance variable initializers
    /// see the enclosing scope; methods and initializers also see the instance variables
    /// and `self`, which are not values, and their own parameters.
    fn object_body(&mut self, node: Node) {
        let saved = self.scope;
        let mut instance = Vec::new();
        let mut selves = Vec::new();
        if let Some(p) = field(node, "self") {
            self.binders(p, &mut selves);
        }
        for child in named(node) {
            match child.kind() {
                "instance_variable_definition" => {
                    if let Some(n) = named(child).into_iter().find(|n| n.kind() == "instance_variable_name") {
                        instance.push(self.text(n));
                    }
                }
                "inheritance_definition" => {
                    // an ancestor (`inherit c as a`) is a value
                    if let Some(alias) = field(child, "alias") {
                        self.binders(alias, &mut selves);
                    }
                }
                _ => {}
            }
        }
        // `self` is a value (a site); instance variables, ancestors and the class
        // parameters are not
        instance.extend(self.class_params.iter().cloned());
        let ancestors = self.object_members(node).1;
        let instance_scope = |b: &mut Self| {
            let saved = b.push_scope(ScopeKind::Instance { names: instance.clone(), ancestors: ancestors.clone() });
            if !selves.is_empty() {
                b.push_scope(ScopeKind::Locals { names: selves.clone() });
            }
            saved
        };
        for child in named(node) {
            match child.kind() {
                "inheritance_definition" => {
                    if let Some(class) = field(child, "class") {
                        self.expression_children(class);
                    }
                }
                "instance_variable_definition" => {
                    for c in named(child) {
                        if c.kind() != "instance_variable_name" {
                            self.expression(c);
                        }
                    }
                }
                "method_definition" => {
                    let inner = instance_scope(self);
                    for p in named(child).into_iter().filter(|n| n.kind() == "parameter") {
                        self.pattern_expressions(p);
                        let mut names = Vec::new();
                        self.binders(p, &mut names);
                        if !names.is_empty() {
                            self.push_scope(ScopeKind::Locals { names });
                        }
                    }
                    if let Some(body) = field(child, "body") {
                        self.expression(body);
                    }
                    self.scope = inner;
                }
                "class_initializer" => {
                    let inner = instance_scope(self);
                    self.expression_children(child);
                    self.scope = inner;
                }
                kind if kind.ends_with("pattern") => {}
                _ => {}
            }
        }
        self.scope = saved;
    }

    fn match_case(&mut self, case: Node) {
        let pattern: Vec<Node> = field(case, "pattern").into_iter().collect();
        for p in &pattern {
            self.pattern_expressions(*p);
        }
        let rest: Vec<Node> = named(case).into_iter().filter(|n| Some(*n) != pattern.first().copied()).collect();
        self.with_patterns(&pattern, |b| {
            for r in rest {
                if r.kind() == "guard" {
                    b.expression_children(r);
                } else {
                    b.expression(r);
                }
            }
        });
    }

    fn let_expression(&mut self, node: Node) {
        let saved = self.scope;
        // `let open M in e`, `let module M = … in e`, `let exception E in e` (tree-sitter-ocaml
        // 0.26 makes them let expressions)
        if let Some(open) = named(node).into_iter().find(|n| n.kind() == "open_module") {
            let module = field(open, "module");
            if let Some(structure) = module.and_then(|m| self.inline_structure(m)) {
                for item in named(structure) {
                    self.local_structure_item(item);
                }
            } else {
                let path = module.and_then(|m| self.module_path(m));
                self.push_scope(ScopeKind::Open { path });
            }
            if let Some(body) = field(node, "body") {
                self.expression(body);
            }
            self.scope = saved;
            return;
        }
        if let Some(def) = named(node).into_iter().find(|n| n.kind() == "module_definition") {
            for binding in named(def).into_iter().filter(|n| n.kind() == "module_binding") {
                let body = field(binding, "body");
                if let Some(body) = body {
                    self.module_expression_walk(body);
                }
                // `let module M = A.B in`: an alias the resolver follows
                let target = body.filter(|b| b.kind() == "module_path").and_then(|b| self.module_path(b));
                if let Some(name) = named(binding).into_iter().find(|n| n.kind() == "module_name") {
                    let name = self.text(name);
                    self.push_scope(ScopeKind::LocalModule { name, target });
                }
            }
            if let Some(body) = field(node, "body") {
                self.expression(body);
            }
            self.scope = saved;
            return;
        }
        let Some(def) = named(node).into_iter().find(|n| n.kind() == "value_definition") else {
            if let Some(body) = field(node, "body") {
                self.expression(body);
            }
            return;
        };
        let rec = self.is_rec(def);
        let letop = named(def).into_iter().find(|n| n.kind() == "let_operator");
        let bindings: Vec<Node> = named(def).into_iter().filter(|n| n.kind() == "let_binding").collect();
        if let Some(op) = letop {
            let name = self.text(op);
            self.site(name, Vec::new(), "letop", 2, op);
            for and_op in named(def).into_iter().filter(|n| matches!(n.kind(), "let_and_operator" | "and_operator")) {
                let name = self.text(and_op);
                self.site(name, Vec::new(), "letop", 2, and_op);
            }
        }
        let mut names = Vec::new();
        let mut modules = Vec::new();
        for b in &bindings {
            if let Some(p) = field(*b, "pattern") {
                self.binders(p, &mut names);
                self.module_binders(p, &mut modules);
            }
        }
        if rec {
            self.push_scope(ScopeKind::Locals { names: names.clone() });
        }
        for b in &bindings {
            if let Some(p) = field(*b, "pattern") {
                self.pattern_expressions(p);
                // `let+ x and+ y in …` puns `let+ x = x and+ y = y`
                if letop.is_some() && field(*b, "body").is_none() && p.kind() == "value_name" {
                    let name = self.text(p);
                    self.site(name, Vec::new(), "reference", 0, p);
                }
            }
            self.let_binding_body(*b);
        }
        for m in modules {
            self.push_scope(ScopeKind::LocalModule { name: m, target: None });
        }
        if !rec && !names.is_empty() {
            self.push_scope(ScopeKind::Locals { names });
        }
        if let Some(body) = field(node, "body") {
            self.expression(body);
        }
        self.scope = saved;
    }

    // ---------------- signatures ----------------

    fn signature(&mut self, node: Node, module: usize) {
        for child in named(node) {
            self.item_line = line(child);
            if self.optcomp_directive(child) {
                continue;
            }
            match child.kind() {
                "value_specification" | "external" => {
                    if let Some(name) = named(child).into_iter().find(|n| matches!(n.kind(), "value_name" | "parenthesized_operator")) {
                        self.group += 1;
                        let item = self.model.items.len();
                        let kind = if child.kind() == "external" { "external" } else { "val" };
                        let value = self.push_value(self.binder_name(name), module, kind, true, 0, child, item);
                        self.push_item(module, ItemKind::Value { value }, false);
                    }
                }
                "open_module" => {
                    let path = field(child, "module").and_then(|m| self.module_path(m));
                    self.push_item(module, ItemKind::Open { path }, false);
                }
                "include_module_type" => {
                    // `include S` (a module type of the file, resolved by the resolver);
                    // other module types are not known
                    let path = named(child).into_iter().find_map(|t| self.module_type_name(t));
                    match path {
                        Some(p) => self.push_item(module, ItemKind::IncludeType { name: p }, false),
                        None => self.push_item(module, ItemKind::Include { path: None, inline: false }, false),
                    };
                }
                "module_definition" => {
                    for binding in named(child).into_iter().filter(|n| n.kind() == "module_binding") {
                        let Some(name) = named(binding).into_iter().find(|n| n.kind() == "module_name") else { continue };
                        let name = self.text(name);
                        let id = self.push_module(name, Some(module), "signature", binding);
                        self.group += 1;
                        let item = self.push_item(module, ItemKind::Module { defines: id }, false);
                        self.model.modules[id].item = Some(item);
                        let mut ty = field(binding, "module_type").or_else(|| field(binding, "body"));
                        while let Some(t) = ty {
                            match t.kind() {
                                "signature" => {
                                    self.signature(t, id);
                                    break;
                                }
                                "functor_type" => ty = field(t, "codomain"),
                                "module_type_constraint" => ty = field(t, "module_type"),
                                "parenthesized_module_type" => ty = named(t).into_iter().next(),
                                "module_path" => {
                                    // `module M = N` in an interface: an alias
                                    self.model.modules[id].kind = "alias";
                                    self.model.modules[id].target = self.module_path(t);
                                    break;
                                }
                                // `module M : S` (`S with …`): the values of module type S
                                "module_type_path" => {
                                    match self.module_type_name(t) {
                                        Some(name) => {
                                            self.push_item(id, ItemKind::IncludeType { name }, false);
                                        }
                                        // a module type of another unit (`A.S`)
                                        None => self.model.modules[id].opaque = true,
                                    }
                                    break;
                                }
                                // any other module type (`module type of …`, …) is not known
                                _ => {
                                    self.model.modules[id].opaque = true;
                                    break;
                                }
                            }
                        }
                    }
                }
                "module_type_definition" => self.module_type_definition(child, module),
                "type_definition" => self.type_definition(child, module),
                _ => {}
            }
        }
    }

    /// each binding of `type a = … and b = …`; extensions (`type t += …`, `type M.t += …`) and destructive
    /// substitutions (`type t := …` in a signature) declare no type.
    fn type_definition(&mut self, node: Node, module: usize) {
        for (index, binding) in named(node).into_iter().filter(|n| n.kind() == "type_binding").enumerate() {
            let Some(name) = field(binding, "name").filter(|n| n.kind() == "type_constructor") else { continue };
            let mut cursor = binding.walk();
            if binding.children(&mut cursor).any(|c| !c.is_named() && matches!(c.kind(), "+=" | ":=")) {
                continue;
            }
            let kind = match field(binding, "body").map(|b| b.kind()) {
                None => "abstract",
                Some("record_declaration") => "record",
                Some("variant_declaration") => "variant",
                Some("..") => "extensible",
                Some("external_declaration") => "external",
                Some(_) => "alias",
            };
            // the first binding starts at `type`
            let start = if index == 0 { node } else { binding };
            let signature = self.text(start).lines().next().unwrap_or("").trim().to_string();
            self.model.types.push(TypeDecl { name: self.text(name), module, kind, line_start: line(start), line_end: end_line(binding), signature });
        }
    }

    /// `module type S = sig … end`: an Interface whose `val`s an `include S` of a signature
    /// brings.
    fn module_type_definition(&mut self, node: Node, module: usize) {
        let Some(name) = named(node).into_iter().find(|n| n.kind() == "module_type_name") else { return };
        let id = self.push_module(self.text(name), Some(module), "module_type", node);
        let item = self.push_item(module, ItemKind::Module { defines: id }, false);
        self.model.modules[id].item = Some(item);
        let mut ty = field(node, "body");
        // an abstract module type (`module type S`) is not known
        if ty.is_none() {
            self.model.modules[id].opaque = true;
        }
        while let Some(t) = ty {
            match t.kind() {
                "signature" => {
                    self.signature(t, id);
                    break;
                }
                "module_type_constraint" => ty = field(t, "module_type"),
                "parenthesized_module_type" => ty = named(t).into_iter().next(),
                // `module type S = T` of the file brings T's declarations
                "module_type_path" if self.module_type_name(t).is_some() => {
                    let name = self.module_type_name(t).unwrap();
                    self.push_item(id, ItemKind::IncludeType { name }, false);
                    break;
                }
                // `module type S = module type of M`, `A.T`, …: not known
                _ => {
                    self.model.modules[id].opaque = true;
                    break;
                }
            }
        }
    }
}

fn complexity(node: Node) -> ComplexityMetrics {
    let mut builder = ComplexityBuilder::new();
    fn walk(node: Node, b: &mut ComplexityBuilder, depth: usize) {
        match node.kind() {
            "if_expression" => b.add_branch(),
            "match_case" => b.add_branch(),
            "for_expression" | "while_expression" => b.add_loop(),
            "try_expression" => b.add_exception_handler(),
            "infix_expression" => {
                if let Some(op) = node.child_by_field_name("operator") {
                    if matches!(op.kind(), "and_operator" | "or_operator") {
                        b.add_logical_operator();
                    }
                }
            }
            _ => {}
        }
        let nested = matches!(node.kind(), "if_expression" | "match_expression" | "function_expression" | "for_expression" | "while_expression" | "try_expression");
        if nested {
            b.enter_scope();
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk(child, b, depth + 1);
        }
        if nested {
            b.exit_scope();
        }
    }
    walk(node, &mut builder, 0);
    builder.build()
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! declarations and sites of
//! one Objective-C file from the tree-sitter tree, with the facts the cross-file
//! resolution (`objc_bindings` in the server) needs: containers (class interfaces,
//! extensions, categories, implementations, protocols), methods with their full selector,
//! properties with accessors, instance variables, `@synthesize`/`@dynamic`, C functions,
//! class aliases (`#define UIImage NSImage`) and function-like macros of the file; sites
//! are message sends, dot accesses and C calls with the form of the receiver.
//!
//! the file is analyzed through its branch projections (k-th
//! branch of every conditional group, other lines blanked, offsets unchanged) and the
//! model is the union of their facts, identified by position.

use codegraph_parser_api::{truncate_body_prefix, ComplexityBuilder, ComplexityMetrics};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tree_sitter::{Node, Parser};

/// A declared Objective-C type, as far as the source says.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct TypeRef {
    /// Class of an object pointer (`Foo *`, `Foo<P> *`, `__kindof Foo *`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// `instancetype`
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub instancetype: bool,
    /// `typeof(self)` / `__typeof__(self)`
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub self_type: bool,
    /// `id`, `id<P>`, `Class`
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub id: bool,
    /// Not an object (C scalar, struct, …).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scalar: bool,
    /// Type name of a non-pointer declaration (a typedef the repository may declare).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// the type arguments (`NSArray<Node *> *`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<TypeRef>,
    /// `__auto_type x = value;`: the type of that value
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Box<Recv>>,
}

/// `typedef T Name;` of the repository: the class of T and whether Name is a pointer to it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Typedef {
    pub name: String,
    pub class: String,
    pub pointer: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Container {
    /// interface, extension, category_interface, implementation, category_implementation, protocol
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superclass: Option<String>,
    /// the adopted protocols (`<P, Q>` of an interface, category, extension or protocol)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub col: usize,
    pub end_line: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Method {
    pub container: usize,
    /// `-` instance, `+` class
    pub kind: String,
    pub selector: String,
    pub definition: bool,
    pub returns: TypeRef,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    /// Position of the first selector piece.
    pub col: usize,
    pub name_start: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Property {
    pub container: usize,
    pub name: String,
    pub getter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setter: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub class_property: bool,
    pub ty: TypeRef,
    pub line: usize,
    pub col: usize,
    pub start: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Ivar {
    pub container: usize,
    pub name: String,
    pub ty: TypeRef,
    pub line: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PropertyImpl {
    pub container: usize,
    /// synthesize, dynamic
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ivar: Option<String>,
    pub line: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Function {
    pub name: String,
    pub is_static: bool,
    pub returns: TypeRef,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub col: usize,
}

/// A file-scope variable (global) of the file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Global {
    pub name: String,
    pub ty: TypeRef,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "form", rename_all = "snake_case")]
pub enum Recv {
    /// `super`
    Super,
    /// `self`
    SelfRef,
    /// A name not bound to a local or parameter: class, instance variable or global,
    /// decided with the declarations of the repository.
    Name { name: String },
    /// Local variable, parameter or cast with its declared type.
    Typed { ty: TypeRef },
    /// `base.name` (property or implicit property)
    Prop { base: Box<Recv>, name: String },
    /// `self->name`
    Ivar { name: String },
    /// Result of the message site with this start.
    Message { at: usize },
    /// `base[index]`
    Element { base: Box<Recv> },
    /// `c ? a : b`
    Either { a: Box<Recv>, b: Box<Recv> },
    /// Anything else.
    Expr,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "of", rename_all = "snake_case")]
pub enum Caller {
    Method { at: usize },
    Function { at: usize },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Site {
    /// message, property, call, value (a function named, not called)
    pub kind: String,
    /// Selector (message), property name (property) or function name (call).
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub setter: bool,
    /// Receiver (message, property).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recv: Option<Recv>,
    /// The called name is a local variable or parameter (a block call).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_callee: bool,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub col: usize,
    /// Enclosing method or function definition (by its start).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<Caller>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Model {
    pub containers: Vec<Container>,
    pub methods: Vec<Method>,
    pub properties: Vec<Property>,
    pub ivars: Vec<Ivar>,
    pub impls: Vec<PropertyImpl>,
    pub functions: Vec<Function>,
    pub globals: Vec<Global>,
    /// `#define A B` with identifiers: A names B.
    pub aliases: Vec<(String, String)>,
    /// Function-like macros defined in the file.
    pub macros: Vec<String>,
    /// Object-like macros defined in the file (aliases included).
    #[serde(default)]
    pub defines: Vec<String>,
    #[serde(default)]
    pub typedefs: Vec<Typedef>,
    /// `#import`/`#include` targets as written.
    pub imports: Vec<String>,
    pub sites: Vec<Site>,
}

/// Descriptive properties of a method or function node (not part of the facts).
#[derive(Clone, Debug, Default)]
pub struct Desc {
    pub signature: String,
    pub line_end: usize,
    pub parameters: Vec<String>,
    pub doc: Option<String>,
    pub complexity: Option<ComplexityMetrics>,
    pub body_prefix: Option<String>,
}

/// one name declared by a `typedef` of the file, for its Type node (not part of the facts the resolver reads).
#[derive(Clone, Debug, PartialEq)]
pub struct TypeAlias {
    pub name: String,
    pub start: usize,
    pub line: usize,
    pub end_line: usize,
}

/// a C prototype at file scope (`T f(params);`, `extern T f(params);`), for its search-only
/// signature node (not part of the facts the resolver reads).
#[derive(Clone, Debug, PartialEq)]
pub struct Prototype {
    pub name: String,
    pub start: usize,
    pub line: usize,
    pub end_line: usize,
    pub signature: String,
    pub is_static: bool,
    pub is_extern: bool,
}

/// Model of a file with the descriptions of its methods and functions (same order).
#[derive(Default)]
pub struct Analysis {
    pub model: Model,
    pub method_desc: Vec<Desc>,
    pub function_desc: Vec<Desc>,
    pub type_aliases: Vec<TypeAlias>,
    pub prototypes: Vec<Prototype>,
    pub syntax_error: bool,
}

/// the branch projections of a file. Projection k keeps branch
/// min(k, n) of every conditional group with n branches (`#if`, `#elif`…, `#else`); then,
/// for every branch no projection kept in its context, one more projection keeps it with
/// its enclosing groups on the branches that contain it. Every branch of every group is
/// in some projection; excluded lines and the directives become blanks (offsets unchanged).
pub fn projections(src: &str) -> Vec<String> {
    let bytes = src.as_bytes();
    // logical lines (backslash continuations joined)
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let mut end = i;
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            let continued = end > start && bytes[end - 1] == b'\\';
            if !continued {
                lines.push((start, i + 1));
                start = i + 1;
            }
        }
        i += 1;
    }
    if start < bytes.len() {
        lines.push((start, bytes.len()));
    }
    let directive = |s: &str| -> Option<&'static str> {
        let t = s.trim_start_matches([' ', '\t']);
        let t = t.strip_prefix('#')?.trim_start_matches([' ', '\t']);
        let word: String = t.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        match word.as_str() {
            "if" | "ifdef" | "ifndef" => Some("if"),
            "elif" | "elifdef" | "elifndef" | "else" => Some("else"),
            "endif" => Some("endif"),
            _ => None,
        }
    };
    // groups: branch count and enclosing (group, branch)
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut branches: Vec<usize> = Vec::new();
    let mut parents: Vec<Option<(usize, usize)>> = Vec::new();
    let mut owners: Vec<(Option<&str>, Vec<(usize, usize)>)> = Vec::new();
    for &(s, e) in &lines {
        let kind = directive(&src[s..e]);
        match kind {
            Some("if") => {
                owners.push((kind, stack.clone()));
                branches.push(1);
                parents.push(stack.last().copied());
                stack.push((branches.len() - 1, 1));
            }
            Some("else") => {
                if let Some((g, b)) = stack.pop() {
                    branches[g] = b + 1;
                    stack.push((g, b + 1));
                }
                owners.push((kind, stack[..stack.len().saturating_sub(1)].to_vec()));
            }
            Some(_) => {
                stack.pop();
                owners.push((kind, stack.clone()));
            }
            None => owners.push((None, stack.clone())),
        }
    }
    let k_max = branches.iter().copied().max().unwrap_or(1);
    let mut assignments: Vec<Vec<usize>> = (1..=k_max).map(|k| branches.iter().map(|&n| k.min(n)).collect()).collect();
    // a branch is covered when a projection selects it and every enclosing branch
    let covered = |a: &Vec<usize>, g: usize, b: usize| {
        if a[g] != b {
            return false;
        }
        let mut p = parents[g];
        while let Some((pg, pb)) = p {
            if a[pg] != pb {
                return false;
            }
            p = parents[pg];
        }
        true
    };
    for g in 0..branches.len() {
        for b in 1..=branches[g] {
            if assignments.iter().any(|a| covered(a, g, b)) {
                continue;
            }
            let mut a = assignments[0].clone();
            a[g] = b;
            let mut p = parents[g];
            while let Some((pg, pb)) = p {
                a[pg] = pb;
                p = parents[pg];
            }
            assignments.push(a);
        }
    }
    assignments
        .iter()
        .map(|a| {
            let mut out = String::with_capacity(src.len());
            for (&(s, e), (kind, own)) in lines.iter().zip(&owners) {
                let keep = kind.is_none() && own.iter().all(|&(g, b)| a[g] == b);
                if keep {
                    out.push_str(&src[s..e]);
                } else {
                    // one blank per byte: offsets and lines stay those of the source
                    for c in src[s..e].chars() {
                        if c == '\n' || c == '\r' {
                            out.push(c);
                        } else {
                            out.extend(std::iter::repeat_n(' ', c.len_utf8()));
                        }
                    }
                }
            }
            assert_eq!(out.len(), src.len());
            out
        })
        .collect()
}

/// Model of a file: union of the models of its projections.
pub fn analyze_source(src: &str) -> Analysis {
    let mut merged = Analysis::default();
    let mut parser = Parser::new();
    parser.set_language(&crate::ts_objc::LANGUAGE.into()).expect("objc grammar");
    for p in projections(src) {
        let Some(tree) = parser.parse(&p, None) else { continue };
        // attributes in positions the grammar rejects are blanked (offsets unchanged) when that removes errors
        let (p, tree) = match codegraph_parser_api::cfamily_attributes::reparse_without_attributes(&p, &tree, &mut parser) {
            Some((text, tree)) => (text, tree),
            None => (p, tree),
        };
        merged.syntax_error |= tree.root_node().has_error();
        let mut b = Builder { src: p.as_bytes(), m: Model::default(), scopes: Vec::new(), method_desc: Vec::new(), function_desc: Vec::new(), type_aliases: Vec::new(), prototypes: Vec::new() };
        let ctx = Ctx { container: None, caller: None };
        b.items(tree.root_node(), &ctx);
        merge(&mut merged, b);
    }
    merged
}

fn merge(analysis: &mut Analysis, b: Builder) {
    for x in b.prototypes {
        if !analysis.prototypes.iter().any(|y| y.start == x.start && y.name == x.name) {
            analysis.prototypes.push(x);
        }
    }
    for x in b.type_aliases {
        if !analysis.type_aliases.iter().any(|y| y.start == x.start && y.name == x.name) {
            analysis.type_aliases.push(x);
        }
    }
    let into = &mut analysis.model;
    let m = b.m;
    let mut cmap = HashMap::new();
    for (i, c) in m.containers.into_iter().enumerate() {
        let j = match into.containers.iter().position(|x| x.start == c.start && x.kind == c.kind) {
            Some(j) => {
                into.containers[j].end = into.containers[j].end.max(c.end);
                into.containers[j].end_line = into.containers[j].end_line.max(c.end_line);
                j
            }
            None => {
                into.containers.push(c);
                into.containers.len() - 1
            }
        };
        cmap.insert(i, j);
    }
    for (mut x, d) in m.methods.into_iter().zip(b.method_desc) {
        x.container = cmap[&x.container];
        if !into.methods.iter().any(|y| y.start == x.start && y.name_start == x.name_start) {
            into.methods.push(x);
            analysis.method_desc.push(d);
        }
    }
    for mut x in m.properties {
        x.container = cmap[&x.container];
        if !into.properties.iter().any(|y| y.start == x.start && y.name == x.name) {
            into.properties.push(x);
        }
    }
    for mut x in m.ivars {
        x.container = cmap[&x.container];
        if !into.ivars.iter().any(|y| y.line == x.line && y.name == x.name) {
            into.ivars.push(x);
        }
    }
    for mut x in m.impls {
        x.container = cmap[&x.container];
        if !into.impls.iter().any(|y| y.line == x.line && y.name == x.name) {
            into.impls.push(x);
        }
    }
    for (x, d) in m.functions.into_iter().zip(b.function_desc) {
        if !into.functions.iter().any(|y| y.start == x.start) {
            into.functions.push(x);
            analysis.function_desc.push(d);
        }
    }
    for x in m.imports {
        if !into.imports.contains(&x) {
            into.imports.push(x);
        }
    }
    for x in m.globals {
        if !into.globals.contains(&x) {
            into.globals.push(x);
        }
    }
    for x in m.aliases {
        if !into.aliases.contains(&x) {
            into.aliases.push(x);
        }
    }
    for x in m.macros {
        if !into.macros.contains(&x) {
            into.macros.push(x);
        }
    }
    for x in m.defines {
        if !into.defines.contains(&x) {
            into.defines.push(x);
        }
    }
    for x in m.typedefs {
        if !into.typedefs.contains(&x) {
            into.typedefs.push(x);
        }
    }
    for x in m.sites {
        if !into.sites.iter().any(|y| y.start == x.start && y.kind == x.kind && y.caller == x.caller && y.col == x.col) {
            into.sites.push(x);
        }
    }
}

fn children<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.children(&mut c).filter(|c| c.kind() != "comment").collect()
}

fn named<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).filter(|c| c.kind() != "comment").collect()
}

#[derive(Clone, Default)]
struct Scope {
    vars: Vec<(String, TypeRef)>,
}

struct Ctx {
    container: Option<usize>,
    caller: Option<Caller>,
}

struct Builder<'a> {
    src: &'a [u8],
    m: Model,
    scopes: Vec<Scope>,
    method_desc: Vec<Desc>,
    function_desc: Vec<Desc>,
    type_aliases: Vec<TypeAlias>,
    prototypes: Vec<Prototype>,
}

fn complexity(n: Node, src: &[u8], b: &mut ComplexityBuilder) {
    match n.kind() {
        "if_statement" | "switch_statement" => {
            b.add_branch();
            b.enter_scope();
        }
        "else_clause" => b.add_branch(),
        "for_statement" | "while_statement" | "do_statement" => {
            b.add_loop();
            b.enter_scope();
        }
        "binary_expression" => {
            let op = n.child_by_field_name("operator").and_then(|o| o.utf8_text(src).ok()).unwrap_or("");
            if op == "&&" || op == "||" {
                b.add_logical_operator();
            }
        }
        "catch_clause" | "@catch" => b.add_exception_handler(),
        _ => {}
    }
    let mut c = n.walk();
    for ch in n.children(&mut c) {
        complexity(ch, src, b);
    }
    if matches!(n.kind(), "if_statement" | "switch_statement" | "for_statement" | "while_statement" | "do_statement") {
        b.exit_scope();
    }
}

impl<'a> Builder<'a> {
    fn text(&self, n: Node) -> String {
        n.utf8_text(self.src).unwrap_or("").to_string()
    }

    fn desc(&self, n: Node, body: Option<Node>, parameters: Vec<String>) -> Desc {
        let doc = n.prev_sibling().filter(|p| p.kind() == "comment").map(|p| self.text(p));
        Desc {
            signature: self.text(n).lines().next().unwrap_or("").trim_end().to_string(),
            line_end: n.end_position().row + 1,
            parameters,
            doc,
            complexity: body.map(|b| {
                let mut builder = ComplexityBuilder::new();
                complexity(b, self.src, &mut builder);
                builder.build()
            }),
            body_prefix: body.and_then(|b| b.utf8_text(self.src).ok()).filter(|t| !t.is_empty()).map(|t| truncate_body_prefix(t).to_string()),
        }
    }

    fn pos(n: Node) -> (usize, usize) {
        (n.start_position().row + 1, n.start_position().column + 1)
    }

    /// Top-level and container items (descending into preprocessor nodes left by a projection).
    fn items(&mut self, n: Node, ctx: &Ctx) {
        for c in named(n) {
            match c.kind() {
                "class_interface" | "class_implementation" | "protocol_declaration" => self.container(c),
                "function_definition" => self.function(c, ctx),
                "declaration" => self.file_declaration(c, ctx),
                "type_definition" => {
                    self.type_alias(c);
                    self.typedef(c);
                }
                "preproc_def" => self.define(c),
                "preproc_include" => {
                    if let Some(p) = c.child_by_field_name("path") {
                        let t = self.text(p);
                        let t = t.trim_matches(|ch| ch == '"' || ch == '<' || ch == '>').to_string();
                        if !self.m.imports.contains(&t) {
                            self.m.imports.push(t);
                        }
                    }
                }
                "preproc_function_def" => {
                    if let Some(name) = c.child_by_field_name("name") {
                        let name = self.text(name);
                        if !self.m.macros.contains(&name) {
                            self.m.macros.push(name);
                        }
                    }
                }
                "linkage_specification" | "declaration_list" | "preproc_if" | "preproc_ifdef" | "preproc_else"
                | "preproc_elif" => self.items(c, ctx),
                _ => {
                    if ctx.caller.is_some() {
                        self.body(c, ctx);
                    }
                }
            }
        }
    }

    /// every name a `typedef` declares (`typedef int Alias;`, `typedef struct {…} P;`, `typedef void (^B)(void);`).
    fn type_alias(&mut self, n: Node) {
        let mut c = n.walk();
        let decls: Vec<Node> = n.children_by_field_name("declarator", &mut c).collect();
        for d in decls {
            let mut d = Some(d);
            while let Some(x) = d.filter(|x| x.kind() != "type_identifier") {
                d = x.child_by_field_name("declarator").or_else(|| named(x).into_iter().find(|y| y.kind().ends_with("declarator") || y.kind() == "type_identifier"));
            }
            let Some(name) = d else { continue };
            let (line, _) = Self::pos(n);
            self.type_aliases.push(TypeAlias { name: self.text(name), start: n.start_byte(), line, end_line: n.end_position().row + 1 });
        }
    }

    /// `typedef T *Name;` / `typedef C<…> Name;` naming an object type.
    fn typedef(&mut self, n: Node) {
        let Some(spec) = n.child_by_field_name("type") else { return };
        let base = match spec.kind() {
            "type_identifier" => self.text(spec),
            "generic_specifier" => match named(spec).into_iter().find(|c| c.kind() == "type_identifier") {
                Some(b) => self.text(b),
                None => return,
            },
            _ => return,
        };
        let mut c = n.walk();
        let decls: Vec<Node> = n.children_by_field_name("declarator", &mut c).collect();
        for d in decls {
            let pointer = d.kind() == "pointer_declarator";
            let name_node = if pointer { d.child_by_field_name("declarator") } else { Some(d) };
            let Some(name_node) = name_node.filter(|x| x.kind() == "type_identifier") else { continue };
            let t = Typedef { name: self.text(name_node), class: base.clone(), pointer };
            if !self.m.typedefs.contains(&t) {
                self.m.typedefs.push(t);
            }
        }
    }

    fn define(&mut self, n: Node) {
        if let Some(name) = n.child_by_field_name("name") {
            let name = self.text(name);
            if !self.m.defines.contains(&name) {
                self.m.defines.push(name);
            }
        }
        let (Some(name), Some(value)) = (n.child_by_field_name("name"), n.child_by_field_name("value")) else {
            return;
        };
        let v = self.text(value);
        let v = v.trim();
        if !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !v.starts_with(|c: char| c.is_ascii_digit()) {
            let pair = (self.text(name), v.to_string());
            if !self.m.aliases.contains(&pair) {
                self.m.aliases.push(pair);
            }
        }
    }

    fn container(&mut self, n: Node) {
        let kids = children(n);
        let name_node = kids.iter().find(|c| c.kind() == "identifier").copied();
        let Some(name_node) = name_node else { return };
        let name = self.text(name_node);
        let category = n.child_by_field_name("category").map(|c| self.text(c));
        let has_parens = kids.iter().any(|c| c.kind() == "(");
        let kind = match (n.kind(), &category, has_parens) {
            ("protocol_declaration", _, _) => "protocol",
            ("class_interface", Some(_), _) => "category_interface",
            ("class_interface", None, true) => "extension",
            ("class_interface", None, false) => "interface",
            ("class_implementation", Some(_), _) => "category_implementation",
            _ => "implementation",
        };
        let superclass = n.child_by_field_name("superclass").map(|c| self.text(c));
        let protocols = self.adopted_protocols(n, kind);
        let (line, col) = Self::pos(name_node);
        self.m.containers.push(Container {
            kind: kind.into(),
            name,
            category,
            superclass,
            protocols,
            start: name_node.start_byte(),
            end: n.end_byte(),
            line,
            col,
            end_line: n.end_position().row + 1,
        });
        let idx = self.m.containers.len() - 1;
        let ctx = Ctx { container: Some(idx), caller: None };
        self.members(n, &ctx);
    }

    /// the protocols a container adopts. A protocol's `<…>` is a `protocol_reference_list`; for an
    /// interface the grammar reads `<…>` as `parameterized_arguments`: the last list after the superclass or the
    /// category, when every entry is a plain name (`NSArray<NSString *>` are type arguments, not protocols).
    fn adopted_protocols(&self, n: Node, kind: &str) -> Vec<String> {
        let plain = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !t.starts_with(|c: char| c.is_ascii_digit());
        let mut list: Option<Node> = None;
        let mut after = false;
        for c in children(n) {
            match c.kind() {
                "protocol_reference_list" if kind == "protocol" => list = Some(c),
                ":" | ")" => after = true,
                "parameterized_arguments" if after && kind != "protocol" => list = Some(c),
                "instance_variables" | "interface_declaration" | "method_declaration" | "property_declaration" | "@end" => break,
                _ => {}
            }
        }
        let Some(list) = list else { return Vec::new() };
        let names: Vec<String> = named(list).into_iter().map(|x| self.text(x).trim().to_string()).collect();
        if names.is_empty() || !names.iter().all(|t| plain(t)) {
            return Vec::new();
        }
        names
    }

    fn members(&mut self, n: Node, ctx: &Ctx) {
        for c in named(n) {
            match c.kind() {
                "method_declaration" | "method_definition" => self.method(c, ctx),
                "property_declaration" => self.property(c, ctx),
                "instance_variables" => self.ivars(c, ctx),
                "property_implementation" => self.property_impl(c, ctx),
                "function_definition" => self.function(c, ctx),
                "implementation_definition" | "qualified_protocol_interface_declaration" | "interface_declaration"
                | "preproc_if" | "preproc_ifdef" | "preproc_else" | "preproc_elif" => self.members(c, ctx),
                "declaration" => self.file_declaration(c, ctx),
                "preproc_def" => self.define(c),
                _ => {}
            }
        }
    }

    /// Selector of a method declaration/definition and the position of its first piece
    /// (line, column, byte).
    fn selector(&self, n: Node, piece_kinds: &[&str], param_kind: &str) -> (String, Option<(usize, usize, usize)>) {
        let mut sel = String::new();
        let mut pending: Option<String> = None;
        let mut first = None;
        let mut params = 0;
        for c in children(n) {
            if piece_kinds.contains(&c.kind()) {
                if first.is_none() {
                    let (line, col) = Self::pos(c);
                    first = Some((line, col, c.start_byte()));
                }
                pending = Some(self.text(c));
            } else if c.kind() == param_kind {
                params += 1;
                sel.push_str(pending.as_deref().unwrap_or(""));
                sel.push(':');
                pending = None;
            }
        }
        if params == 0 {
            // a unary selector is its first piece; identifiers after it are attribute macros
            // (`- (instancetype)init NS_DESIGNATED_INITIALIZER;`), never the selector
            sel = first.map(|(_, _, start)| {
                children(n).into_iter().find(|c| c.start_byte() == start).map(|c| self.text(c)).unwrap_or_default()
            }).or(pending).unwrap_or_default();
        }
        (sel, first)
    }

    fn method(&mut self, n: Node, ctx: &Ctx) {
        let kids = children(n);
        let kind = kids.first().map(|c| self.text(*c)).unwrap_or_default();
        let returns = kids.iter().find(|c| c.kind() == "method_type").map(|t| self.method_type(*t)).unwrap_or_default();
        let (selector, first) = self.selector(n, &["identifier", "keyword_identifier"], "method_parameter");
        let Some((line, col, name_start)) = first else { return };
        let Some(container) = ctx.container else { return };
        let body = kids.iter().find(|c| c.kind() == "compound_statement").copied();
        self.m.methods.push(Method {
            container,
            kind: if kind == "+" { "+".into() } else { "-".into() },
            selector,
            definition: body.is_some(),
            returns,
            start: n.start_byte(),
            end: n.end_byte(),
            line,
            col,
            name_start,
        });
        let parameters: Vec<String> = kids
            .iter()
            .filter(|c| c.kind() == "method_parameter")
            .filter_map(|p| children(*p).into_iter().rev().find(|c| c.kind() == "identifier").map(|c| self.text(c)))
            .collect();
        let desc = self.desc(n, body, parameters);
        self.method_desc.push(desc);
        if let Some(body) = body {
            let mut scope = Scope::default();
            for p in kids.iter().filter(|c| c.kind() == "method_parameter") {
                let pk = children(*p);
                let ty = pk.iter().find(|c| c.kind() == "method_type").map(|t| self.method_type(*t)).unwrap_or_default();
                if let Some(name) = pk.iter().rev().find(|c| c.kind() == "identifier") {
                    scope.vars.push((self.text(*name), ty));
                }
            }
            self.scopes.push(scope);
            let ctx = Ctx { container: ctx.container, caller: Some(Caller::Method { at: n.start_byte() }) };
            self.body(body, &ctx);
            self.scopes.pop();
        }
    }

    /// `(T)` of a method: its type_name.
    fn method_type(&self, n: Node) -> TypeRef {
        match named(n).into_iter().find(|c| c.kind() == "type_name") {
            Some(t) => self.type_name(t),
            None => TypeRef { id: true, ..Default::default() },
        }
    }

    fn type_name(&self, t: Node) -> TypeRef {
        let kids = named(t);
        let pointer = kids.iter().any(|c| matches!(c.kind(), "abstract_pointer_declarator" | "abstract_block_pointer_declarator"));
        let spec = kids.iter().find(|c| !matches!(c.kind(), "type_qualifier" | "abstract_pointer_declarator" | "abstract_block_pointer_declarator"));
        match spec {
            Some(s) => self.specifier(*s, pointer),
            None => TypeRef::default(),
        }
    }

    fn specifier(&self, s: Node, pointer: bool) -> TypeRef {
        match s.kind() {
            "type_identifier" => {
                let name = self.text(s);
                if name == "instancetype" {
                    TypeRef { instancetype: true, ..Default::default() }
                } else if pointer {
                    TypeRef { class: Some(name), ..Default::default() }
                } else {
                    TypeRef { scalar: true, name: Some(name), ..Default::default() }
                }
            }
            "generic_specifier" => match named(s).into_iter().find(|c| c.kind() == "type_identifier") {
                Some(base) if pointer => TypeRef {
                    class: Some(self.text(base)),
                    args: named(s).into_iter().filter(|c| c.kind() == "type_name").map(|t| self.type_name(t)).collect(),
                    ..Default::default()
                },
                _ => TypeRef { scalar: true, ..Default::default() },
            },
            "typedefed_specifier" => {
                let t = self.text(s);
                if t.starts_with("id") || t.starts_with("Class") {
                    TypeRef { id: true, ..Default::default() }
                } else {
                    TypeRef { scalar: true, ..Default::default() }
                }
            }
            "typeof_specifier" => {
                let inner = named(s);
                if inner.len() == 1 && inner[0].kind() == "identifier" {
                    let name = self.text(inner[0]);
                    if name == "self" {
                        TypeRef { self_type: true, ..Default::default() }
                    } else {
                        // typeof(x) of a local or parameter: its declared type
                        self.lookup(&name).unwrap_or_default()
                    }
                } else {
                    TypeRef::default()
                }
            }
            "type_descriptor" => {
                let kids = named(s);
                let pointer = kids.iter().any(|c| c.kind() == "abstract_pointer_declarator");
                match kids.iter().find(|c| !matches!(c.kind(), "type_qualifier" | "abstract_pointer_declarator")) {
                    Some(x) => self.specifier(*x, pointer),
                    None => TypeRef::default(),
                }
            }
            _ => TypeRef { scalar: !pointer, ..Default::default() },
        }
    }

    /// Declarator name, whether it is a pointer (`*x`) and the name position (line, column, byte).
    fn declarator(&self, d: Node) -> Option<(String, bool, (usize, usize, usize))> {
        let mut n = d;
        let mut pointer = false;
        loop {
            match n.kind() {
                "identifier" | "field_identifier" => {
                    let (line, col) = Self::pos(n);
                    return Some((self.text(n), pointer, (line, col, n.start_byte())));
                }
                "pointer_declarator" => {
                    pointer = true;
                    n = n.child_by_field_name("declarator")?;
                }
                "init_declarator" | "attributed_declarator" | "parenthesized_declarator" => {
                    n = n.child_by_field_name("declarator").or_else(|| named(n).into_iter().next())?;
                }
                "array_declarator" | "function_declarator" | "block_pointer_declarator" => return None,
                _ => return None,
            }
        }
    }

    fn decl_type(&self, spec: Option<Node>, pointer: bool) -> TypeRef {
        match spec {
            Some(s) => self.specifier(s, pointer),
            None => TypeRef::default(),
        }
    }

    fn property(&mut self, n: Node, ctx: &Ctx) {
        let Some(container) = ctx.container else { return };
        let mut getter = None;
        let mut setter = None;
        let mut readonly = false;
        let mut class_property = false;
        if let Some(attrs) = named(n).into_iter().find(|c| c.kind() == "property_attributes_declaration") {
            for a in named(attrs) {
                let ids: Vec<String> = named(a).into_iter().map(|c| self.text(c)).collect();
                let full = self.text(a);
                match ids.first().map(String::as_str) {
                    Some("getter") if ids.len() > 1 => getter = Some(ids[1].clone()),
                    Some("setter") if ids.len() > 1 => setter = Some(format!("{}:", ids[1].trim_end_matches(':'))),
                    Some("readonly") => readonly = true,
                    Some("class") => class_property = true,
                    _ => {
                        if full.trim() == "class" {
                            class_property = true;
                        }
                    }
                }
            }
        }
        let Some(decl) = named(n).into_iter().find(|c| c.kind() == "struct_declaration") else { return };
        let kids = named(decl);
        // IBOutlet/IBInspectable expand to nothing (Interface Builder annotations)
        let spec = kids
            .iter()
            .find(|c| {
                !matches!(c.kind(), "type_qualifier" | "struct_declarator" | "attribute_specifier" | "availability_attribute_specifier" | "storage_class_specifier")
                    && !(c.kind() == "type_identifier" && matches!(self.text(**c).as_str(), "IBOutlet" | "IBInspectable"))
            })
            .copied();
        for d in kids.iter().filter(|c| c.kind() == "struct_declarator") {
            let Some(inner) = named(*d).into_iter().next() else { continue };
            let (name, ty, name_node) = match self.declarator(inner) {
                Some((name, pointer, pos)) => (name, self.decl_type(spec, pointer), pos),
                // block or function pointer property: `void (^handler)(…)`
                None => match self.declarator_name(inner) {
                    Some((name, pos)) => (name, TypeRef { id: true, ..Default::default() }, pos),
                    None => continue,
                },
            };
            let (line, col, name_start) = name_node;
            let cap = {
                let mut c = name.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            };
            self.m.properties.push(Property {
                container,
                getter: getter.clone().unwrap_or_else(|| name.clone()),
                setter: if readonly { None } else { Some(setter.clone().unwrap_or_else(|| format!("set{cap}:"))) },
                class_property,
                name,
                ty,
                line,
                col,
                start: name_start,
            });
        }
    }

    fn ivars(&mut self, n: Node, ctx: &Ctx) {
        let Some(container) = ctx.container else { return };
        for v in named(n) {
            let decls: Vec<Node> = match v.kind() {
                "instance_variable" => named(v).into_iter().filter(|c| c.kind() == "struct_declaration").collect(),
                _ => Vec::new(),
            };
            for decl in decls {
                let kids = named(decl);
                let spec = kids.iter().find(|c| !matches!(c.kind(), "type_qualifier" | "struct_declarator")).copied();
                for d in kids.iter().filter(|c| c.kind() == "struct_declarator") {
                    let Some(inner) = named(*d).into_iter().next() else { continue };
                    let Some((name, pointer, name_node)) = self.declarator(inner) else { continue };
                    let ty = self.decl_type(spec, pointer);
                    self.m.ivars.push(Ivar { container, name, ty, line: name_node.0 });
                }
            }
        }
    }

    fn property_impl(&mut self, n: Node, ctx: &Ctx) {
        let Some(container) = ctx.container else { return };
        let kids = children(n);
        let kind = if kids.first().map(|c| c.kind()) == Some("@dynamic") { "dynamic" } else { "synthesize" };
        let mut i = 0;
        while i < kids.len() {
            if kids[i].kind() == "identifier" {
                let name = self.text(kids[i]);
                let mut ivar = None;
                if i + 2 < kids.len() && kids[i + 1].kind() == "=" && kids[i + 2].kind() == "identifier" {
                    ivar = Some(self.text(kids[i + 2]));
                    i += 2;
                }
                self.m.impls.push(PropertyImpl { container, kind: kind.into(), name, ivar, line: Self::pos(kids[i]).0 });
            }
            i += 1;
        }
    }

    fn function(&mut self, n: Node, ctx: &Ctx) {
        let Some(d) = n.child_by_field_name("declarator") else { return };
        let mut fd = d;
        let mut pointer = false;
        while fd.kind() == "pointer_declarator" {
            pointer = true;
            match fd.child_by_field_name("declarator") {
                Some(x) => fd = x,
                None => return,
            }
        }
        if fd.kind() != "function_declarator" {
            return;
        }
        let Some(name_node) = fd.child_by_field_name("declarator") else { return };
        if name_node.kind() != "identifier" {
            return;
        }
        // FOUNDATION_STATIC_INLINE, NS_INLINE and CG_INLINE expand to `static inline`
        let is_static = named(n).iter().any(|c| {
            c.kind() == "storage_class_specifier" && matches!(self.text(*c).as_str(), "static" | "FOUNDATION_STATIC_INLINE" | "NS_INLINE" | "CG_INLINE")
        });
        let returns = self.decl_type(n.child_by_field_name("type"), pointer);
        let (line, col) = Self::pos(name_node);
        self.m.functions.push(Function { name: self.text(name_node), is_static, returns, start: n.start_byte(), end: n.end_byte(), line, col });
        let mut scope = Scope::default();
        if let Some(params) = fd.child_by_field_name("parameters") {
            self.params(params, &mut scope);
        }
        let desc = self.desc(n, n.child_by_field_name("body"), scope.vars.iter().map(|(n, _)| n.clone()).collect());
        self.function_desc.push(desc);
        self.scopes.push(scope);
        let ctx = Ctx { container: ctx.container, caller: Some(Caller::Function { at: n.start_byte() }) };
        if let Some(body) = n.child_by_field_name("body") {
            self.body(body, &ctx);
        }
        self.scopes.pop();
    }

    fn params(&self, params: Node, scope: &mut Scope) {
        for p in named(params).into_iter().filter(|c| c.kind() == "parameter_declaration") {
            let spec = p.child_by_field_name("type");
            if let Some(d) = p.child_by_field_name("declarator") {
                if let Some((name, pointer, _)) = self.declarator(d) {
                    scope.vars.push((name, self.decl_type(spec, pointer)));
                } else if let Some(name) = self.block_param_name(d) {
                    scope.vars.push((name, TypeRef { scalar: true, ..Default::default() }));
                }
            }
        }
    }

    /// Name and position of any declarator (block, function and array declarators included).
    fn declarator_name(&self, d: Node) -> Option<(String, (usize, usize, usize))> {
        let mut n = d;
        for _ in 0..8 {
            if matches!(n.kind(), "identifier" | "field_identifier") {
                let (line, col) = Self::pos(n);
                return Some((self.text(n), (line, col, n.start_byte())));
            }
            n = n.child_by_field_name("declarator").or_else(|| {
                named(n).into_iter().find(|c| {
                    matches!(c.kind(), "identifier" | "field_identifier" | "block_pointer_declarator" | "pointer_declarator"
                        | "parenthesized_declarator" | "function_declarator" | "array_declarator")
                })
            })?;
        }
        None
    }

    /// Name of a block-pointer or function-pointer declarator (`void (^done)(void)`).
    /// the function name of a prototype declarator (`f(…)`, `*f(…)`); a function pointer variable
    /// (`int (*fp)(int);`) is not a prototype.
    fn prototype_name(&self, d: Node) -> Option<String> {
        match d.kind() {
            "function_declarator" => d.child_by_field_name("declarator").filter(|x| x.kind() == "identifier").map(|x| self.text(x)),
            "pointer_declarator" | "attributed_declarator" => d.child_by_field_name("declarator").and_then(|x| self.prototype_name(x)),
            _ => None,
        }
    }

    fn block_param_name(&self, d: Node) -> Option<String> {
        let mut n = d;
        for _ in 0..8 {
            if n.kind() == "identifier" {
                return Some(self.text(n));
            }
            n = n.child_by_field_name("declarator").or_else(|| named(n).into_iter().find(|c| {
                matches!(c.kind(), "identifier" | "block_pointer_declarator" | "pointer_declarator" | "parenthesized_declarator" | "function_declarator")
            }))?;
        }
        None
    }

    /// A file-scope declaration: global variables (with their type) and function-like names.
    fn file_declaration(&mut self, n: Node, ctx: &Ctx) {
        if ctx.caller.is_some() {
            return;
        }
        let spec = n.child_by_field_name("type");
        let mut c = n.walk();
        for d in n.children_by_field_name("declarator", &mut c) {
            // a prototype (a function declarator naming an identifier, under pointer return declarators)
            if let Some(name) = self.prototype_name(d) {
                let storage = |class: &str| children(n).iter().any(|x| x.kind() == "storage_class_specifier" && self.text(*x) == class);
                let (line, _) = Self::pos(n);
                let p = Prototype {
                    name,
                    start: n.start_byte(),
                    line,
                    end_line: n.end_position().row + 1,
                    signature: self.text(n).split_whitespace().collect::<Vec<_>>().join(" "),
                    is_static: storage("static"),
                    is_extern: storage("extern"),
                };
                if !self.prototypes.iter().any(|x| x.start == p.start && x.name == p.name) {
                    self.prototypes.push(p);
                }
            }
            if let Some((name, pointer, _)) = self.declarator(d) {
                let g = Global { name, ty: self.decl_type(spec, pointer) };
                if !self.m.globals.contains(&g) {
                    self.m.globals.push(g);
                }
            } else if let Some(name) = self.block_param_name(d) {
                if d.kind() != "function_declarator" {
                    let g = Global { name, ty: TypeRef { scalar: true, ..Default::default() } };
                    if !self.m.globals.contains(&g) {
                        self.m.globals.push(g);
                    }
                }
            }
        }
        // initializers may contain blocks with sites (file-scope statics): none recorded
    }

    fn lookup(&self, name: &str) -> Option<TypeRef> {
        for s in self.scopes.iter().rev() {
            if let Some((_, t)) = s.vars.iter().rev().find(|(n, _)| n == name) {
                return Some(t.clone());
            }
        }
        None
    }

    /// the C grammar reads the declaration of a local function pointer whose return type is
    /// a type name it does not know (`NSString* (*localized)(void) = dlsym(…);`) as the expression
    /// `NSString * ((*localized)(void) = dlsym(…))`. That expression is not valid C (a call result is not
    /// assignable), nor is a call whose arguments are C type keywords (`T *(*f)(void);`): both are the declaration
    /// of `localized` / `f`. Returns the declared name and the initializer.
    fn misread_fn_pointer<'t>(&self, stmt: Node<'t>) -> Option<(Node<'t>, Option<Node<'t>>)> {
        let e = named(stmt).into_iter().next()?;
        if e.kind() != "binary_expression" || e.child_by_field_name("left")?.kind() != "identifier" {
            return None;
        }
        if e.child_by_field_name("operator").map(|o| o.kind()) != Some("*") {
            return None;
        }
        let right = e.child_by_field_name("right")?;
        let (call, value) = match right.kind() {
            "assignment_expression" => (right.child_by_field_name("left")?, right.child_by_field_name("right")),
            "call_expression" => (right, None),
            _ => return None,
        };
        if call.kind() != "call_expression" {
            return None;
        }
        let f = call.child_by_field_name("function")?;
        let inner = named(f).into_iter().next()?;
        if f.kind() != "parenthesized_expression" || inner.kind() != "pointer_expression" {
            return None;
        }
        let name = inner.child_by_field_name("argument")?;
        if name.kind() != "identifier" {
            return None;
        }
        if value.is_none() {
            const TYPE_WORDS: [&str; 9] = ["void", "int", "char", "short", "long", "float", "double", "unsigned", "signed"];
            let args = named(call.child_by_field_name("arguments")?);
            if args.is_empty() || !args.iter().all(|a| a.kind() == "identifier" && TYPE_WORDS.contains(&self.text(*a).as_str())) {
                return None;
            }
        }
        Some((name, value))
    }

    fn declare_local(&mut self, n: Node) {
        let spec = n.child_by_field_name("type");
        let mut c = n.walk();
        let decls: Vec<Node> = n.children_by_field_name("declarator", &mut c).collect();
        for d in decls {
            if let Some((name, pointer, _)) = self.declarator(d) {
                let mut ty = self.decl_type(spec, pointer);
                if spec.is_some_and(|s| self.text(s) == "__auto_type") {
                    ty = TypeRef { value: d.child_by_field_name("value").map(|v| Box::new(self.recv_quiet(v))), ..Default::default() };
                }
                if let Some(s) = self.scopes.last_mut() {
                    s.vars.push((name, ty));
                }
            } else if let Some(name) = self.block_param_name(d) {
                if let Some(s) = self.scopes.last_mut() {
                    s.vars.push((name, TypeRef { scalar: true, ..Default::default() }));
                }
            }
        }
    }

    /// Statements and expressions of a body.
    fn body(&mut self, n: Node, ctx: &Ctx) {
        match n.kind() {
            "compound_statement" => {
                self.scopes.push(Scope::default());
                for c in named(n) {
                    self.body(c, ctx);
                }
                self.scopes.pop();
            }
            "declaration" => {
                // initializers are evaluated before the name is in scope of later declarators
                let mut c = n.walk();
                let decls: Vec<Node> = n.children_by_field_name("declarator", &mut c).collect();
                for d in &decls {
                    if d.kind() == "init_declarator" {
                        if let Some(v) = d.child_by_field_name("value") {
                            self.function_value(v, ctx);
                            self.body(v, ctx);
                        }
                    }
                }
                self.declare_local(n);
            }
            "for_statement" => {
                self.scopes.push(Scope::default());
                let kids = named(n);
                // for (T *x in coll)
                if let (Some(spec), true) = (n.child_by_field_name("type"), kids.iter().any(|c| c.kind() == "pointer_declarator" || c.kind() == "identifier")) {
                    if let Some(d) = kids.iter().find(|c| matches!(c.kind(), "pointer_declarator") || (c.kind() == "identifier" && c.start_byte() >= spec.end_byte())) {
                        if let Some((name, pointer, _)) = self.declarator(*d) {
                            let ty = self.decl_type(Some(spec), pointer);
                            self.scopes.last_mut().unwrap().vars.push((name, ty));
                        }
                    }
                }
                for c in kids {
                    if c.kind() == "declaration" {
                        self.body(c, ctx);
                    } else if !matches!(c.kind(), "pointer_declarator" | "type_identifier" | "primitive_type") {
                        self.body(c, ctx);
                    }
                }
                self.scopes.pop();
            }
            "expression_statement" if self.misread_fn_pointer(n).is_some() => {
                let (name, value) = self.misread_fn_pointer(n).unwrap();
                if let Some(v) = value {
                    self.function_value(v, ctx);
                    self.body(v, ctx);
                }
                let id = self.text(name);
                if let Some(s) = self.scopes.last_mut() {
                    s.vars.push((id, TypeRef { scalar: true, ..Default::default() }));
                }
            }
            "block_literal" => {
                let mut scope = Scope::default();
                // `^(T a) {…}`, or with a return type `^R (T a) {…}` (parameters inside the type)
                fn find_params(n: Node) -> Option<Node> {
                    if n.kind() == "parameter_list" {
                        return Some(n);
                    }
                    named(n).into_iter().filter(|c| c.kind() != "compound_statement").find_map(find_params)
                }
                for c in named(n) {
                    if c.kind() != "compound_statement" {
                        if let Some(p) = find_params(c) {
                            self.params(p, &mut scope);
                            break;
                        }
                    }
                }
                self.scopes.push(scope);
                for c in named(n) {
                    if c.kind() == "compound_statement" {
                        self.body(c, ctx);
                    }
                }
                self.scopes.pop();
            }
            "message_expression" => {
                self.message(n, ctx);
            }
            "field_expression" => {
                self.field(n, ctx, false);
            }
            "assignment_expression" => {
                if let Some(l) = n.child_by_field_name("left") {
                    if l.kind() == "field_expression" {
                        self.field(l, ctx, true);
                    } else {
                        self.body(l, ctx);
                    }
                }
                if let Some(r) = n.child_by_field_name("right") {
                    self.function_value(r, ctx);
                    self.body(r, ctx);
                }
            }
            "return_statement" => {
                for v in named(n) {
                    self.function_value(v, ctx);
                    self.body(v, ctx);
                }
            }
            "call_expression" => {
                let f = n.child_by_field_name("function");
                if let Some(f) = f {
                    if f.kind() == "identifier" {
                        let name = self.text(f);
                        let local_callee = self.lookup(&name).is_some();
                        let (line, col) = Self::pos(n);
                        self.m.sites.push(Site {
                            kind: "call".into(),
                            name,
                            setter: false,
                            recv: None,
                            local_callee,
                            start: n.start_byte(),
                            end: n.end_byte(),
                            line,
                            col,
                            caller: ctx.caller.clone(),
                        });
                    } else {
                        self.body(f, ctx);
                    }
                }
                if let Some(a) = n.child_by_field_name("arguments") {
                    // `qsort(…, compare)`, `register(&handler)`
                    for value in named(a) {
                        self.function_value(value, ctx);
                    }
                    self.body(a, ctx);
                }
            }
            "extobjc_statement" => {
                // `@weakify(x)` / `@strongify(x)`: invocations of the libextobjc macros
                if let Some(m) = n.child_by_field_name("macro") {
                    let name = self.text(m);
                    if name != "onExit" {
                        let (line, col) = Self::pos(m);
                        self.m.sites.push(Site {
                            kind: "call".into(),
                            name,
                            setter: false,
                            recv: None,
                            local_callee: false,
                            start: m.start_byte(),
                            end: n.end_byte(),
                            line,
                            col,
                            caller: ctx.caller.clone(),
                        });
                    }
                }
                for c in named(n) {
                    self.body(c, ctx);
                }
            }
            _ => {
                for c in named(n) {
                    self.body(c, ctx);
                }
            }
        }
    }

    fn recv(&mut self, n: Node, ctx: &Ctx) -> Recv {
        match n.kind() {
            "identifier" => {
                let name = self.text(n);
                match name.as_str() {
                    "self" => Recv::SelfRef,
                    "super" => Recv::Super,
                    _ => match self.lookup(&name) {
                        Some(ty) => Recv::Typed { ty },
                        None => Recv::Name { name },
                    },
                }
            }
            "parenthesized_expression" => match named(n).into_iter().next() {
                Some(i) => self.recv(i, ctx),
                None => Recv::Expr,
            },
            "message_expression" => {
                self.message(n, ctx);
                Recv::Message { at: n.start_byte() }
            }
            "field_expression" => {
                let op = children(n).iter().find(|c| matches!(c.kind(), "." | "->")).map(|c| c.kind().to_string());
                let field = n.child_by_field_name("field").map(|f| self.text(f)).unwrap_or_default();
                let base = n.child_by_field_name("argument");
                if op.as_deref() == Some("->") {
                    if let Some(b) = base {
                        if b.kind() == "identifier" && self.text(b) == "self" {
                            return Recv::Ivar { name: field };
                        }
                        self.body(b, ctx);
                    }
                    return Recv::Expr;
                }
                self.field(n, ctx, false);
                let base = base.map(|b| self.recv_quiet(b)).unwrap_or(Recv::Expr);
                Recv::Prop { base: Box::new(base), name: field }
            }
            "cast_expression" => {
                let ty = n.child_by_field_name("type").map(|t| self.cast_type(t)).unwrap_or_default();
                if let Some(v) = n.child_by_field_name("value") {
                    self.body(v, ctx);
                }
                Recv::Typed { ty }
            }
            _ => {
                self.body(n, ctx);
                self.recv_quiet(n)
            }
        }
    }

    /// `f` or `&f` given as an argument or a value: a function, when it is no local.
    fn function_value(&mut self, value: Node, ctx: &Ctx) {
        let value = if value.kind() == "pointer_expression" && self.text(value).starts_with('&') { value.child_by_field_name("argument").unwrap_or(value) } else { value };
        if value.kind() == "identifier" && self.lookup(&self.text(value)).is_none() {
            let (line, col) = Self::pos(value);
            let name = self.text(value);
            self.m.sites.push(Site { kind: "value".into(), name, setter: false, recv: None, local_callee: false, start: value.start_byte(), end: value.end_byte(), line, col, caller: ctx.caller.clone() });
        }
    }

    /// Receiver form of an already visited expression (no sites recorded).
    fn recv_quiet(&self, n: Node) -> Recv {
        match n.kind() {
            "identifier" => {
                let name = self.text(n);
                match name.as_str() {
                    "self" => Recv::SelfRef,
                    "super" => Recv::Super,
                    _ => match self.lookup(&name) {
                        Some(ty) => Recv::Typed { ty },
                        None => Recv::Name { name },
                    },
                }
            }
            "parenthesized_expression" => named(n).into_iter().next().map(|i| self.recv_quiet(i)).unwrap_or(Recv::Expr),
            "message_expression" => Recv::Message { at: n.start_byte() },
            "field_expression" => {
                let op = children(n).iter().find(|c| matches!(c.kind(), "." | "->")).map(|c| c.kind().to_string());
                let field = n.child_by_field_name("field").map(|f| self.text(f)).unwrap_or_default();
                let base = n.child_by_field_name("argument");
                if op.as_deref() == Some("->") {
                    return match base {
                        Some(b) if b.kind() == "identifier" && self.text(b) == "self" => Recv::Ivar { name: field },
                        _ => Recv::Expr,
                    };
                }
                let base = base.map(|b| self.recv_quiet(b)).unwrap_or(Recv::Expr);
                Recv::Prop { base: Box::new(base), name: field }
            }
            "cast_expression" => Recv::Typed { ty: n.child_by_field_name("type").map(|t| self.cast_type(t)).unwrap_or_default() },
            "subscript_expression" => match n.child_by_field_name("argument") {
                Some(a) => Recv::Element { base: Box::new(self.recv_quiet(a)) },
                None => Recv::Expr,
            },
            "conditional_expression" => match (n.child_by_field_name("consequence"), n.child_by_field_name("alternative")) {
                (Some(a), Some(b)) => Recv::Either { a: Box::new(self.recv_quiet(a)), b: Box::new(self.recv_quiet(b)) },
                _ => Recv::Expr,
            },
            _ => Recv::Expr,
        }
    }

    fn cast_type(&self, t: Node) -> TypeRef {
        match t.kind() {
            "type_descriptor" => self.specifier(t, false),
            _ => TypeRef::default(),
        }
    }

    fn message(&mut self, n: Node, ctx: &Ctx) {
        let recv = match n.child_by_field_name("receiver") {
            Some(r) => self.recv(r, ctx),
            None => Recv::Expr,
        };
        // selector: method pieces, each followed by ':' when it takes an argument
        let kids = children(n);
        let mut sel = String::new();
        let mut cursor = n.walk();
        let methods: Vec<Node> = n.children_by_field_name("method", &mut cursor).collect();
        for m in &methods {
            sel.push_str(&self.text(*m));
            let next = kids.iter().position(|k| k.id() == m.id()).and_then(|i| kids.get(i + 1));
            if next.map(|k| k.kind()) == Some(":") {
                sel.push(':');
            }
        }
        let (line, col) = Self::pos(n);
        self.m.sites.push(Site {
            kind: "message".into(),
            name: sel,
            setter: false,
            recv: Some(recv),
            local_callee: false,
            start: n.start_byte(),
            end: n.end_byte(),
            line,
            col,
            caller: ctx.caller.clone(),
        });
        // arguments
        let recv_id = n.child_by_field_name("receiver").map(|r| r.id());
        for k in kids {
            if Some(k.id()) == recv_id || methods.iter().any(|m| m.id() == k.id()) || !k.is_named() {
                continue;
            }
            self.body(k, ctx);
        }
    }

    /// A dot access `base.name` (setter when it is assigned).
    fn field(&mut self, n: Node, ctx: &Ctx, setter: bool) {
        let op = children(n).iter().find(|c| matches!(c.kind(), "." | "->")).map(|c| c.kind().to_string());
        let base = n.child_by_field_name("argument");
        let Some(field) = n.child_by_field_name("field") else { return };
        if op.as_deref() != Some(".") {
            if let Some(b) = base {
                if !(b.kind() == "identifier") {
                    self.body(b, ctx);
                }
            }
            return;
        }
        let recv = match base {
            Some(b) => self.recv(b, ctx),
            None => Recv::Expr,
        };
        let (line, col) = Self::pos(field);
        self.m.sites.push(Site {
            kind: "property".into(),
            name: self.text(field),
            setter,
            recv: Some(recv),
            local_callee: false,
            start: field.start_byte(),
            end: field.end_byte(),
            line,
            col,
            caller: ctx.caller.clone(),
        });
    }
}

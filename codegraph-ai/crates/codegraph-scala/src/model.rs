// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the packages, imports,
//! templates (object/class/trait/enum), member definitions and call sites of one Scala file,
//! with the scope each site sees: local names that shadow, the enclosing templates and the
//! imports in force.

use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use serde::Serialize;
use tree_sitter::Node;

#[derive(Debug, Clone, Serialize)]
pub struct Template {
    /// The fully qualified name (package plus enclosing templates).
    pub name: String,
    /// object | class | trait | enum | package (a package object: `pkg.name.package`) | anonymous (`new T { … }`: no name,
    /// no node)
    pub kind: &'static str,
    pub outer: Option<usize>,
    /// The parent types as written (`Bar`, `Baz[T]` → `Baz`).
    pub parents: Vec<String>,
    /// Member names defined in the body (defs, vals, vars, nested templates, …).
    pub members: Vec<String>,
    /// the members a subclass does not have
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub private: Vec<String>,
    /// The import scope of the template body.
    pub imports: usize,
    /// Index in `Model::package_sets` of the packages visible at the template.
    pub packages: usize,
    pub line_start: usize,
    pub line_end: usize,
    /// the compiler's `<package>.<file>$package` object of Scala 3 top-level definitions (no node).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub synthetic: bool,
    /// (element, annotation as written) of the template, its `val`/`var` members and its
    /// constructor parameters
    #[serde(skip)]
    pub annotations: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Method {
    pub name: String,
    pub template: usize,
    /// Parameter counts of the first parameter list: (required, total, varargs); None when
    /// the method has no parameter list.
    pub arity: Option<(usize, usize, bool)>,
    pub is_abstract: bool,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    pub parameters: Vec<String>,
    pub visibility: &'static str,
    #[serde(skip)]
    pub complexity: Option<ComplexityMetrics>,
    /// (element, annotation as written) of the method and its parameters
    #[serde(skip)]
    pub annotations: Vec<(String, String)>,
}

/// One import scope: its imports and the scope it is nested in.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ImportScope {
    pub parent: Option<usize>,
    /// (name in scope, path) — explicit and renamed imports
    pub explicit: Vec<(String, String)>,
    /// paths imported with `_`
    pub wildcards: Vec<String>,
    /// names hidden from a wildcard (`{x => _, _}`)
    pub hidden: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Site {
    pub name: String,
    /// The qualifier path of `Q.m` / `Q m x` when it is a stable path of names
    /// (`Utils`, `org.apache.Utils`, `this`).
    pub qualifier: Option<String>,
    /// call (with arguments) | select (no arguments) | infix
    pub kind: &'static str,
    /// Number of arguments in the first argument list (calls and infix).
    pub args: Option<usize>,
    /// The name (or the qualifier's first segment) is a local name of an enclosing scope.
    pub local: bool,
    pub template: Option<usize>,
    pub imports: usize,
    pub package: String,
    /// Index in `Model::package_sets`: the packages whose members are visible (one per
    /// package clause: `package a.b; package c` sees a.b and a.b.c).
    pub packages: usize,
    pub line: usize,
    pub col: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub caller: Option<usize>,
    /// `Q.m[T]` with explicit type arguments, not itself an argument of a call (no eta-expansion
    /// of an overload taking parameters)
    pub type_applied: bool,
    /// the receiver of `e.m(…)` / `e.m` / `e op x` is an expression, not a stable path
    /// (`B.newBuilder().add(1).build()`): the site is reported and never bound (the receiver type is not inferred)
    pub expr_receiver: bool,
    /// `Q.m = e`: a call of `m_=`
    pub assigned: bool,
}

/// a `type X = …` (or abstract `type X`) member of a template or of the compilation unit. Not serialized into
/// `scala_model`: `scala_bindings` never sees it.
#[derive(Debug, Clone)]
pub struct TypeAlias {
    pub name: String,
    /// The template whose body declares it (None: top level of the file).
    pub template: Option<usize>,
    /// The dotted name in the language form (`p.Outer.Alias`, top level `p.Alias`).
    pub qualified: String,
    pub visibility: &'static str,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Model {
    pub package: String,
    pub templates: Vec<Template>,
    pub methods: Vec<Method>,
    pub scopes: Vec<ImportScope>,
    pub package_sets: Vec<Vec<String>>,
    /// The import declarations as written (Module nodes).
    #[serde(skip)]
    pub import_texts: Vec<String>,
    #[serde(skip)]
    pub sites: Vec<Site>,
    #[serde(skip)]
    pub type_aliases: Vec<TypeAlias>,
    /// the functions defined in a method: (name, method, first line, last line, signature)
    #[serde(skip)]
    pub local_functions: Vec<(String, Option<usize>, usize, usize, String)>,
}

fn named(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|n| !n.kind().contains("comment")).collect()
}

fn line(node: Node) -> usize {
    node.start_position().row + 1
}

fn end_line(node: Node) -> usize {
    let end = node.end_position();
    if end.column == 0 && end.row > node.start_position().row { end.row } else { end.row + 1 }
}

struct Builder<'s> {
    source: &'s [u8],
    model: Model,
    package: String,
    /// packages opened by the package clauses around the current position
    packages: Vec<String>,
    template: Option<usize>,
    /// the innermost class without a name around, below `template`
    anonymous: Option<usize>,
    scope: usize,
    caller: Option<usize>,
    /// local names of the enclosing defs, lambdas, blocks and cases
    locals: Vec<Vec<String>>,
    /// the file name without extension, and the synthetic template of each package
    stem: String,
    toplevel: std::collections::HashMap<String, usize>,
}

pub fn analyze(root: Node, source: &[u8], stem: &str) -> Model {
    let mut b = Builder {
        source,
        model: Model { scopes: vec![ImportScope::default()], ..Default::default() },
        package: String::new(),
        packages: Vec::new(),
        template: None,
        anonymous: None,
        scope: 0,
        caller: None,
        locals: Vec::new(),
        stem: stem.to_owned(),
        toplevel: Default::default(),
    };
    b.statements(root);
    b.model.package = b.package.clone();
    b.model
}

fn join(a: &str, b: &str) -> String {
    if a.is_empty() { b.to_owned() } else { format!("{a}.{b}") }
}

impl<'s> Builder<'s> {
    fn text(&self, node: Node) -> String {
        let t = node.utf8_text(self.source).unwrap_or("");
        t.strip_prefix('`').and_then(|x| x.strip_suffix('`')).unwrap_or(t).to_owned()
    }

    fn new_scope(&mut self) -> usize {
        self.model.scopes.push(ImportScope { parent: Some(self.scope), ..Default::default() });
        self.model.scopes.len() - 1
    }

    fn is_local(&self, name: &str) -> bool {
        self.locals.iter().any(|l| l.iter().any(|n| n == name))
    }

    /// The statements of a file, a package body or a block share one import scope.
    fn statements(&mut self, node: Node) {
        for child in named(node) {
            self.walk(child);
        }
    }

    fn import(&mut self, node: Node) {
        self.model.import_texts.push(self.text(node).trim_start_matches("import").trim().to_owned());
        let mut path: Vec<String> = Vec::new();
        let scope = self.scope;
        for child in named(node) {
            match child.kind() {
                "identifier" => path.push(self.text(child)),
                "namespace_wildcard" => self.model.scopes[scope].wildcards.push(path.join(".")),
                "namespace_selectors" => {
                    let base = path.join(".");
                    for sel in named(child) {
                        match sel.kind() {
                            "identifier" => {
                                let n = self.text(sel);
                                self.model.scopes[scope].explicit.push((n.clone(), join(&base, &n)));
                            }
                            "arrow_renamed_identifier" | "as_renamed_identifier" => {
                                let name = sel.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default();
                                let alias = sel.child_by_field_name("alias").map(|n| self.text(n)).unwrap_or_default();
                                if alias == "_" || sel.child_by_field_name("alias").is_some_and(|a| a.kind() == "wildcard") {
                                    self.model.scopes[scope].hidden.push((name, base.clone()));
                                } else {
                                    self.model.scopes[scope].explicit.push((alias, join(&base, &name)));
                                }
                            }
                            "namespace_wildcard" | "wildcard" => self.model.scopes[scope].wildcards.push(base.clone()),
                            _ => {}
                        }
                    }
                    path.clear();
                }
                "as_renamed_identifier" | "arrow_renamed_identifier" => {
                    let name = child.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default();
                    let alias = child.child_by_field_name("alias").map(|n| self.text(n)).unwrap_or_default();
                    self.model.scopes[scope].explicit.push((alias, join(&path.join("."), &name)));
                    path.clear();
                }
                _ => {}
            }
        }
        if let Some(last) = path.last().cloned() {
            let full = path.join(".");
            self.model.scopes[scope].explicit.push((last, full));
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "package_clause" => {
                let name = node.child_by_field_name("name").map(|n| named(n).iter().map(|i| self.text(*i)).collect::<Vec<_>>().join(".")).unwrap_or_default();
                match node.child_by_field_name("body") {
                    Some(body) => {
                        let nested = join(&self.package, &name);
                        let saved = std::mem::replace(&mut self.package, nested.clone());
                        self.packages.push(nested);
                        let saved_scope = self.scope;
                        self.scope = self.new_scope();
                        self.statements(body);
                        self.scope = saved_scope;
                        self.packages.pop();
                        self.package = saved;
                    }
                    None => {
                        self.package = join(&self.package, &name);
                        self.packages.push(self.package.clone());
                    }
                }
            }
            "import_declaration" => self.import(node),
            "object_definition" | "class_definition" | "trait_definition" | "enum_definition" | "package_object" => self.template(node),
            "function_definition" | "function_declaration" => self.function(node),
            "type_definition" => {
                self.type_alias(node);
                self.walk_children(node);
            }
            "block" | "template_body" | "indented_block" | "case_block" => {
                let saved = self.scope;
                self.scope = self.new_scope();
                let locals = if node.kind() == "template_body" { Vec::new() } else { self.block_locals(node) };
                self.locals.push(locals);
                self.statements(node);
                self.locals.pop();
                self.scope = saved;
            }
            "lambda_expression" => {
                let params = node.child_by_field_name("parameters").map(|p| self.binders(p)).unwrap_or_default();
                self.locals.push(params);
                for child in named(node) {
                    if Some(child) != node.child_by_field_name("parameters") {
                        self.walk(child);
                    }
                }
                self.locals.pop();
            }
            "case_clause" => {
                let binds = node.child_by_field_name("pattern").map(|p| self.binders(p)).unwrap_or_default();
                self.locals.push(binds);
                for child in named(node) {
                    if Some(child) != node.child_by_field_name("pattern") {
                        self.walk(child);
                    }
                }
                self.locals.pop();
            }
            "for_expression" => {
                // generator patterns bind names for the rest of the comprehension
                let mut binds = Vec::new();
                // the field also covers the parentheses around the enumerators, and an enumerator is
                // `pattern <- value` (or `pattern = value`) without field names; a guard binds nothing
                for e in named(node).into_iter().filter(|c| c.kind() == "enumerators") {
                    for en in named(e) {
                        if let [p, _, ..] = named(en)[..] {
                            binds.extend(self.binders(p));
                        }
                    }
                }
                self.locals.push(binds);
                self.walk_children(node);
                self.locals.pop();
            }
            "call_expression" => self.call(node),
            // `new T(…)` is a call site of the constructor of `T`, reported at the type's name
            "instance_expression" => {
                let written = named(node).into_iter().find(|c| matches!(c.kind(), "type_identifier" | "stable_type_identifier" | "generic_type"));
                let base = written.map(|t| if t.kind() == "generic_type" { t.child_by_field_name("type").unwrap_or(t) } else { t });
                if let Some(t) = base {
                    let count = named(node).into_iter().find(|c| c.kind() == "arguments").map(|a| named(a).len());
                    let text = self.text(t);
                    let (qualifier, name) = match text.rsplit_once('.') {
                        Some((q, n)) => (Some(q.trim().to_owned()), n.trim().to_owned()),
                        None => (None, text),
                    };
                    self.site(name, qualifier, "new", count, t);
                    if let Some(site) = self.model.sites.last_mut() {
                        // a type name, never a local value
                        site.local = false;
                    }
                }
                match named(node).into_iter().find(|c| c.kind() == "template_body") {
                    Some(body) => {
                        for child in named(node).into_iter().filter(|c| *c != body) {
                            self.walk(child);
                        }
                        self.anonymous_class(node, body);
                    }
                    None => self.walk_children(node),
                }
            }
            "infix_expression" => {
                let op = node.child_by_field_name("operator");
                if let (Some(o), Some(left)) = (op.filter(|o| o.kind() == "identifier"), node.child_by_field_name("left")) {
                    let qualifier = self.stable_path(left);
                    let name = self.text(o);
                    let expr = qualifier.is_none();
                    self.site(name, qualifier, "infix", Some(1), o);
                    if expr {
                        self.mark_expr_receiver();
                    }
                }
                self.walk_children(node);
            }
            "field_expression" => {
                // `Q.m` without arguments (a parameterless method or a field)
                let assigned = node.parent().is_some_and(|p| p.kind() == "assignment_expression" && p.child_by_field_name("left") == Some(node));
                let at = self.model.sites.len();
                if let (Some(value), Some(field)) = (node.child_by_field_name("value"), node.child_by_field_name("field")) {
                    if let Some(q) = self.stable_path(value) {
                        let name = self.text(field);
                        self.site(name, Some(q), "select", None, field);
                        let generic = node.parent().filter(|p| p.kind() == "generic_function");
                        let argument = generic.unwrap_or(node).parent().is_some_and(|p| p.kind() == "arguments");
                        if generic.is_some() && !argument {
                            if let Some(site) = self.model.sites.last_mut() {
                                site.type_applied = true;
                            }
                        }
                    } else {
                        let name = self.text(field);
                        self.site(name, None, "select", None, field);
                        self.mark_expr_receiver();
                        self.walk(value);
                    }
                    if let Some(site) = self.model.sites.get_mut(at).filter(|_| assigned) {
                        site.assigned = true;
                    }
                }
            }
            _ => self.walk_children(node),
        }
    }

    fn walk_children(&mut self, node: Node) {
        for child in named(node) {
            self.walk(child);
        }
    }

    /// A stable path of names (`a.b.C`, `this`) as written, else None.
    fn stable_path(&self, node: Node) -> Option<String> {
        match node.kind() {
            "identifier" => Some(self.text(node)),
            "field_expression" => {
                let v = self.stable_path(node.child_by_field_name("value")?)?;
                Some(format!("{v}.{}", self.text(node.child_by_field_name("field")?)))
            }
            _ => None,
        }
    }

    fn call(&mut self, node: Node) {
        let args = node.child_by_field_name("arguments");
        let count = args.map(|a| named(a).len());
        let mut function = node.child_by_field_name("function");
        // `f[T](…)`
        if let Some(f) = function.filter(|f| f.kind() == "generic_function") {
            function = f.child_by_field_name("function");
        }
        match function {
            Some(f) if f.kind() == "identifier" => {
                let name = self.text(f);
                self.site(name, None, "call", count, f);
            }
            Some(f) if f.kind() == "field_expression" => {
                let value = f.child_by_field_name("value");
                let field = f.child_by_field_name("field");
                match (value.and_then(|v| self.stable_path(v)), field) {
                    (Some(q), Some(m)) => {
                        let name = self.text(m);
                        self.site(name, Some(q), "call", count, m);
                    }
                    (None, m) => {
                        if let (Some(v), Some(m)) = (value, m) {
                            let name = self.text(m);
                            self.site(name, None, "call", count, m);
                            self.mark_expr_receiver();
                            self.walk(v);
                        } else if let Some(v) = value {
                            self.walk(v);
                        }
                    }
                    _ => {}
                }
            }
            Some(f) => self.walk(f),
            None => {}
        }
        for child in named(node) {
            if Some(child) != node.child_by_field_name("function") {
                self.walk(child);
            }
        }
    }

    fn site(&mut self, name: String, qualifier: Option<String>, kind: &'static str, args: Option<usize>, at: Node) {
        let first = qualifier.as_deref().map(|q| q.split('.').next().unwrap_or("")).unwrap_or(&name).to_owned();
        let local = first != "this" && self.is_local(&first);
        let p = at.start_position();
        let packages = self.package_set();
        self.model.sites.push(Site {
            name,
            qualifier,
            kind,
            args,
            local,
            template: self.anonymous.or(self.template),
            imports: self.scope,
            package: self.package.clone(),
            packages,
            line: p.row + 1,
            col: p.column,
            start_byte: at.start_byte(),
            end_byte: at.end_byte(),
            caller: self.caller,
            type_applied: false,
            expr_receiver: false,
            assigned: false,
        });
    }

    fn mark_expr_receiver(&mut self) {
        if let Some(site) = self.model.sites.last_mut() {
            // a member of the receiver's type, never a local name nor an enclosing member
            site.expr_receiver = true;
            site.local = false;
        }
    }

    fn package_set(&mut self) -> usize {
        match self.model.package_sets.iter().position(|s| *s == self.packages) {
            Some(i) => i,
            None => {
                self.model.package_sets.push(self.packages.clone());
                self.model.package_sets.len() - 1
            }
        }
    }

    /// Names bound by a pattern or a parameter list.
    fn binders(&self, node: Node) -> Vec<String> {
        let mut out = Vec::new();
        self.collect_binders(node, &mut out);
        out
    }

    fn collect_binders(&self, node: Node, out: &mut Vec<String>) {
        match node.kind() {
            "identifier" => {
                let t = self.text(node);
                // a capitalized name in a pattern is a stable identifier, not a binder
                if t.chars().next().is_some_and(|c| c.is_lowercase() || c == '_') {
                    out.push(t);
                }
            }
            "type_identifier" | "stable_identifier" | "stable_type_identifier" | "generic_type" | "literal" => {}
            "case_class_pattern" | "infix_pattern" => {
                for (i, child) in named(node).into_iter().enumerate() {
                    // the extractor/operator itself is not a binder
                    if i == 0 && node.kind() == "case_class_pattern" {
                        continue;
                    }
                    if node.kind() == "infix_pattern" && Some(child) == node.child_by_field_name("operator") {
                        continue;
                    }
                    self.collect_binders(child, out);
                }
            }
            "typed_pattern" => {
                if let Some(p) = node.child_by_field_name("pattern") {
                    self.collect_binders(p, out);
                }
            }
            "parameter" | "binding" | "class_parameter" => {
                if let Some(n) = node.child_by_field_name("name") {
                    out.push(self.text(n));
                }
            }
            _ => {
                for child in named(node) {
                    self.collect_binders(child, out);
                }
            }
        }
    }

    /// Local definitions of a block (vals, vars, defs, objects, classes), visible in it.
    fn block_locals(&self, block: Node) -> Vec<String> {
        let mut out = Vec::new();
        for stmt in named(block) {
            match stmt.kind() {
                "val_definition" | "var_definition" | "val_declaration" | "var_declaration" => {
                    // (an abstract `val x: T` has a name, no pattern)
                    let mut cursor = stmt.walk();
                    let names: Vec<Node> = stmt.children_by_field_name("name", &mut cursor).collect();
                    for p in stmt.child_by_field_name("pattern").into_iter().chain(names) {
                        if p.kind() == "identifier" { out.push(self.text(p)) } else { self.collect_binders(p, &mut out) }
                    }
                }
                "function_definition" | "function_declaration" | "object_definition" | "class_definition" | "trait_definition" | "given_definition" => {
                    if let Some(n) = stmt.child_by_field_name("name") {
                        out.push(self.text(n));
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn template(&mut self, node: Node) {
        let kind = match node.kind() {
            "object_definition" => "object",
            "package_object" => "package",
            "trait_definition" => "trait",
            "enum_definition" => "enum",
            _ => "class",
        };
        let short = node.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default();
        let name = match self.template {
            Some(t) => join(&self.model.templates[t].name, &short),
            None => join(&self.package, &short),
        };
        // `package object util` holds the members of package `util`
        let name = if kind == "package" { format!("{name}.package") } else { name };
        let mut parents = Vec::new();
        if let Some(ext) = node.child_by_field_name("extend") {
            for t in named(ext) {
                let base = if t.kind() == "generic_type" { t.child_by_field_name("type").unwrap_or(t) } else { t };
                if matches!(base.kind(), "type_identifier" | "stable_type_identifier") {
                    parents.push(self.text(base));
                } else if t.kind() != "arguments" {
                    parents.push("?".to_owned());
                }
            }
        }
        let body = node.child_by_field_name("body");
        let members = body.map(|b| self.block_locals(b)).unwrap_or_default();
        // a class's constructor parameters are members too (`val`) or at least in scope
        let class_params: Vec<String> = named(node)
            .into_iter()
            .filter(|c| c.kind() == "class_parameters")
            .flat_map(|c| self.binders(c))
            .collect();
        // a parameter without `val` belongs to the class only
        let case = named(node).into_iter().any(|c| c.kind() == "modifiers" && self.text(c).split_whitespace().any(|w| w == "case")) || (0..node.child_count()).filter_map(|i| node.child(i as _)).any(|c| c.kind() == "case");
        let hidden_params: Vec<String> = named(node).into_iter().filter(|c| c.kind() == "class_parameters" && !case).flat_map(named)
            .filter(|p| p.kind() == "class_parameter" && !(0..p.child_count()).filter_map(|i| p.child(i as _)).any(|c| matches!(c.kind(), "val" | "var")))
            .filter_map(|p| p.child_by_field_name("name").map(|n| self.text(n))).collect();
        self.model.templates.push(Template {
            name,
            kind,
            outer: self.anonymous.or(self.template),
            parents,
            members: members.into_iter().chain(class_params.iter().cloned()).collect(),
            private: body.map(|b| self.private_members(b)).unwrap_or_default().into_iter().chain(hidden_params).collect(),
            imports: self.scope,
            packages: 0,
            line_start: line(node),
            line_end: end_line(node),
            synthetic: false,
            annotations: self.template_annotations(node),
        });
        let index = self.model.templates.len() - 1;
        self.model.templates[index].packages = self.package_set();
        // parent constructor arguments run in the enclosing scope
        if let Some(ext) = node.child_by_field_name("extend") {
            // `extends Base(1)` calls the constructor of `Base`, reported at the type's name
            let first = named(ext).into_iter().next();
            if let (Some(t), Some(args)) = (first, first.and_then(|t| t.next_named_sibling()).filter(|a| a.kind() == "arguments")) {
                let base = if t.kind() == "generic_type" { t.child_by_field_name("type").unwrap_or(t) } else { t };
                let text = self.text(base);
                let (qualifier, name) = match text.rsplit_once('.') {
                    Some((q, n)) => (Some(q.trim().to_owned()), n.trim().to_owned()),
                    None => (None, text),
                };
                self.site(name, qualifier, "new", Some(named(args).len()), base);
                if let Some(site) = self.model.sites.last_mut() {
                    site.local = false;
                }
            }
            self.walk(ext);
        }
        let saved = (self.template.replace(index), self.caller.take(), std::mem::take(&mut self.locals));
        let anonymous = self.anonymous.take();
        self.locals.push(class_params);
        if let Some(b) = body {
            self.walk(b);
        }
        self.template = saved.0;
        self.caller = saved.1;
        self.locals = saved.2;
        self.anonymous = anonymous;
    }

    /// The parent types an `extends` clause or a `new` writes; `?` for one that is not a plain name.
    fn parents_of(&self, types: &[Node]) -> Vec<String> {
        types.iter().map(|t| if t.kind() == "generic_type" { t.child_by_field_name("type").unwrap_or(*t) } else { *t })
            .map(|t| if matches!(t.kind(), "type_identifier" | "stable_type_identifier") { self.text(t) } else { "?".to_owned() }).collect()
    }

    /// the body of `new T { … }`: its members and those of `T` come before the ones around. It is no
    /// declaration of the repository: its functions belong to the code around, as before.
    fn anonymous_class(&mut self, node: Node, body: Node) {
        let types: Vec<Node> = named(node).into_iter().filter(|c| c.end_byte() <= body.start_byte() && c.kind() != "arguments").collect();
        let template = Template {
            name: String::new(),
            kind: "anonymous",
            outer: self.anonymous.or(self.template),
            parents: self.parents_of(&types),
            members: self.block_locals(body),
            private: Vec::new(),
            imports: self.scope,
            packages: self.package_set(),
            line_start: line(body),
            line_end: end_line(body),
            synthetic: true,
            annotations: Vec::new(),
        };
        self.model.templates.push(template);
        let saved = self.anonymous.replace(self.model.templates.len() - 1);
        self.walk(body);
        self.anonymous = saved;
    }

    /// The private members of a body: a subclass does not have them.
    fn private_members(&self, body: Node) -> Vec<String> {
        named(body).into_iter().filter(|m| {
            let modifiers = named(*m).into_iter().find(|c| c.kind() == "modifiers").map(|c| self.text(c)).unwrap_or_default();
            modifiers.split_whitespace().any(|w| matches!(w, "private" | "private[this]"))
        }).flat_map(|m| {
            let mut cursor = m.walk();
            let names: Vec<String> = m.children_by_field_name("name", &mut cursor).map(|n| self.text(n)).collect();
            names.into_iter().chain(m.child_by_field_name("pattern").filter(|p| p.kind() == "identifier").map(|p| self.text(p)))
        }).collect()
    }

    /// the synthetic object holding the top-level definitions of the current package of the file.
    fn toplevel_template(&mut self, def: Node) -> usize {
        if let Some(&index) = self.toplevel.get(&self.package) {
            return index;
        }
        let unit = def.parent().unwrap_or(def);
        let members = self.block_locals(unit);
        self.model.templates.push(Template {
            name: join(&self.package, &format!("{}$package", self.stem)),
            kind: "object",
            outer: None,
            parents: Vec::new(),
            members,
            private: Vec::new(),
            imports: self.scope,
            packages: 0,
            line_start: line(unit),
            line_end: end_line(unit),
            synthetic: true,
            annotations: Vec::new(),
        });
        let index = self.model.templates.len() - 1;
        self.model.templates[index].packages = self.package_set();
        self.toplevel.insert(self.package.clone(), index);
        index
    }

    fn function(&mut self, node: Node) {
        // a def of the compilation unit or of a package body, also inside a top-level `extension` or `given … with`
        // (not one local to a top-level val's block)
        let mut at_top = false;
        let mut up = node.parent();
        while let Some(p) = up {
            let parent_kind = p.parent().map(|g| g.kind());
            match p.kind() {
                "compilation_unit" => at_top = true,
                "extension_definition" | "given_definition" => {
                    up = p.parent();
                    continue;
                }
                _ if matches!(parent_kind, Some("package_clause")) => at_top = true,
                _ if matches!(parent_kind, Some("extension_definition" | "given_definition")) => {
                    up = p.parent();
                    continue;
                }
                _ => {}
            }
            break;
        }
        let toplevel = (self.template.is_none() && self.caller.is_none() && at_top).then(|| self.toplevel_template(node));
        if toplevel.is_some() {
            self.template = toplevel;
        }
        self.member_function(node);
        if toplevel.is_some() {
            self.template = None;
        }
    }

    /// a type member of a template body or of the compilation unit (not a local one of a block or a def).
    fn type_alias(&mut self, node: Node) {
        let declared = match self.template {
            Some(_) => self.caller.is_none() && self.locals.len() <= 2,
            None => self.caller.is_none() && self.locals.is_empty(),
        };
        let Some(name) = node.child_by_field_name("name").map(|n| self.text(n)).filter(|n| declared && !n.is_empty()) else { return };
        let template = self.template.filter(|&t| !self.model.templates[t].synthetic);
        let qualified = match template {
            Some(t) => join(&self.model.templates[t].name, &name),
            None => join(&self.package, &name),
        };
        let modifiers = named(node).into_iter().find(|c| c.kind() == "modifiers").map(|m| self.text(m)).unwrap_or_default();
        let visibility = if modifiers.contains("private") { "private" } else if modifiers.contains("protected") { "protected" } else { "public" };
        self.model.type_aliases.push(TypeAlias { name, template, qualified, visibility, line_start: line(node), line_end: end_line(node) });
    }

    /// the `annotation` children of a node.
    fn annotations_of(&self, node: Node) -> Vec<String> {
        named(node).into_iter().filter(|c| c.kind() == "annotation").map(|a| self.text(a)).collect()
    }

    fn template_annotations(&self, node: Node) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self.annotations_of(node).into_iter().map(|a| ("type".to_owned(), a)).collect();
        for params in named(node).into_iter().filter(|c| c.kind() == "class_parameters") {
            for p in named(params).into_iter().filter(|c| c.kind() == "class_parameter") {
                let name = p.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default();
                out.extend(self.annotations_of(p).into_iter().map(|a| (format!("field:{name}"), a)));
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            for member in named(body).into_iter().filter(|c| matches!(c.kind(), "val_definition" | "var_definition" | "val_declaration" | "var_declaration")) {
                let name = member.child_by_field_name("pattern").or_else(|| member.child_by_field_name("name")).map(|n| self.text(n)).unwrap_or_default();
                out.extend(self.annotations_of(member).into_iter().map(|a| (format!("field:{name}"), a)));
            }
        }
        out
    }

    fn method_annotations(&self, node: Node) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self.annotations_of(node).into_iter().map(|a| ("method".to_owned(), a)).collect();
        for params in named(node).into_iter().filter(|c| c.kind() == "parameters") {
            for p in named(params).into_iter().filter(|c| c.kind() == "parameter") {
                let name = p.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default();
                out.extend(self.annotations_of(p).into_iter().map(|a| (format!("parameter:{name}"), a)));
            }
        }
        out
    }

    fn member_function(&mut self, node: Node) {
        let name = node.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default();
        let params: Vec<Node> = named(node).into_iter().filter(|c| c.kind() == "parameters").collect();
        let arity = params.first().map(|p| {
            let list: Vec<Node> = named(*p).into_iter().filter(|x| x.kind() == "parameter").collect();
            let is_varargs = |x: &Node| self.text(*x).trim_end().ends_with('*');
            // a varargs parameter takes zero or more arguments: it is not required
            let required = list.iter().filter(|x| x.child_by_field_name("default_value").is_none() && !is_varargs(x)).count();
            let varargs = list.iter().any(is_varargs);
            (required, list.len(), varargs)
        });
        let names: Vec<String> = params.iter().flat_map(|p| self.binders(*p)).collect();
        let body = node.child_by_field_name("body");
        let member = self.template.is_some() && self.caller.is_none() && self.locals.len() <= 2;
        let index = if member {
            let header_end = body.map(|b| b.start_byte()).unwrap_or(node.end_byte());
            let signature = String::from_utf8_lossy(&self.source[node.start_byte()..header_end]).split_whitespace().collect::<Vec<_>>().join(" ");
            let modifiers = named(node).into_iter().find(|c| c.kind() == "modifiers").map(|m| self.text(m)).unwrap_or_default();
            let visibility = if modifiers.contains("private") { "private" } else if modifiers.contains("protected") { "protected" } else { "public" };
            self.model.methods.push(Method {
                name: name.clone(),
                template: self.template.unwrap(),
                arity,
                is_abstract: node.kind() == "function_declaration",
                line_start: line(node),
                line_end: end_line(node),
                signature: signature.trim_end_matches('=').trim().to_owned(),
                parameters: names.clone(),
                visibility,
                complexity: body.map(|b| complexity(b, self.source)),
                annotations: self.method_annotations(node),
            });
            Some(self.model.methods.len() - 1)
        } else {
            let header = String::from_utf8_lossy(&self.source[node.start_byte()..body.map_or(node.end_byte(), |b| b.start_byte())]).split_whitespace().collect::<Vec<_>>().join(" ");
            if body.is_some() && self.caller.is_some() {
                self.model.local_functions.push((name.clone(), self.caller, line(node), end_line(node), header.trim_end_matches('=').trim().to_owned()));
            }
            None
        };
        // parameters are locals of the body (default values see the earlier ones)
        let saved_caller = if index.is_some() { std::mem::replace(&mut self.caller, index) } else { self.caller };
        self.locals.push(names);
        for p in &params {
            self.walk(*p);
        }
        if let Some(b) = body {
            self.walk(b);
        }
        self.locals.pop();
        self.caller = saved_caller;
    }
}

/// Cyclomatic complexity of a method body (the rules of the previous visitor).
fn complexity(body: Node, source: &[u8]) -> ComplexityMetrics {
    fn visit(node: Node, source: &[u8], builder: &mut ComplexityBuilder) {
        match node.kind() {
            "if_expression" => {
                builder.add_branch();
                builder.enter_scope();
            }
            "else_clause" | "case_clause" => builder.add_branch(),
            "match_expression" => builder.enter_scope(),
            "for_expression" | "while_expression" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "catch_clause" | "finally_clause" => builder.add_exception_handler(),
            "infix_expression" => {
                let text = node.utf8_text(source).unwrap_or("");
                if text.contains("&&") || text.contains("||") {
                    builder.add_logical_operator();
                }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            visit(child, source, builder);
        }
        if matches!(node.kind(), "if_expression" | "for_expression" | "while_expression" | "match_expression") {
            builder.exit_scope();
        }
    }
    let mut builder = ComplexityBuilder::new();
    visit(body, source, &mut builder);
    builder.build()
}

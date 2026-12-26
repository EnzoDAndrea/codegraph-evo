// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// module, types, ports, top-level
// and `let` values, imports and call sites of an Elm file from the tree-sitter-elm AST,
// with the site rules of the reference formatter's AST (`elm-format --json`): an
// application of a lower-case reference is a site; its module is the import its
// qualifier aliases or the import that exposes it by name. In-file resolution: `let`
// values in scope, then the module's top-level values; the rest is left to the
// cross-file bindings or stays an explicit unresolved site.

use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Debug, Clone)]
pub struct Decl {
    pub kind: &'static str,
    pub name: String,
    pub parent: Option<usize>,
    pub params: Option<usize>,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    /// `let` values: bytes of the enclosing `let ... in ...` where the name is in scope.
    pub scope: Option<(usize, usize)>,
    pub complexity: Option<ComplexityMetrics>,
}

impl Decl {
    pub fn is_type(&self) -> bool {
        matches!(self.kind, "type" | "type_alias")
    }
}

#[derive(Debug, Clone)]
pub struct Import {
    pub module: String,
    pub alias: Option<String>,
    /// Values exposed by name; `exposing (..)` is `open`.
    pub values: Vec<String>,
    pub open: bool,
    pub line: usize,
}

#[derive(Debug, Clone)]
pub struct Site {
    pub caller: Option<usize>,
    pub name: String,
    /// Qualifier as written (`D` in `D.succeed`).
    pub qualifier: Option<String>,
    /// Module as the reference formatter resolves it (alias / explicit exposing).
    pub module: Option<String>,
    /// every module imported under the qualifier when several share it; the cross-file
    /// bindings pick the one that exposes the name.
    pub candidates: Vec<String>,
    pub arity: usize,
    pub line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub resolution: Result<usize, &'static str>,
    /// a declaration named as a value (an argument such as `Maybe.map f`, an element of a tuple,
    /// a top-level constant), not applied
    pub reference: bool,
    /// the modules imported with `exposing (..)`, for a bare name nothing in the file binds
    pub open: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Model {
    pub module: Option<String>,
    /// Values the module exposes by name; `exposing (..)` is `exposes_all`.
    pub exposes: Vec<String>,
    pub exposes_all: bool,
    pub decls: Vec<Decl>,
    pub imports: Vec<Import>,
    pub sites: Vec<Site>,
}

fn field<'n>(node: Node<'n>, name: &str) -> Option<Node<'n>> {
    let mut cursor = node.walk();
    let found = node.children_by_field_name(name, &mut cursor).find(|c| c.is_named());
    found
}

/// Last line of a declaration without the comments tree-sitter attaches after it.
fn content_end(node: Node) -> usize {
    let mut cursor = node.walk();
    let children: Vec<Node> = node.children(&mut cursor).collect();
    match children.iter().rev().find(|c| !matches!(c.kind(), "line_comment" | "block_comment")) {
        Some(last) if last.child_count() > 0 => content_end(*last),
        Some(last) => last.end_position().row + 1,
        None => node.end_position().row + 1,
    }
}

fn named<'n>(node: Node<'n>) -> Vec<Node<'n>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|c| !matches!(c.kind(), "line_comment" | "block_comment")).collect()
}

struct Walker<'a> {
    source: &'a [u8],
    model: Model,
    /// The names the patterns around the expression bind, innermost last. Kept on the way down: `parent` of a node walks down
    /// from the root, so asking it for each name of a deep expression costs the cube of the depth.
    bound: Vec<String>,
}

pub fn analyze(root: Node, source: &[u8]) -> Model {
    let mut walker = Walker { source, model: Model::default(), bound: Vec::new() };
    walker.file(root);
    let mut model = walker.model;
    resolve(&mut model);
    model
}

impl<'a> Walker<'a> {
    fn text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    fn line(node: Node) -> usize {
        node.start_position().row + 1
    }

    fn file(&mut self, root: Node) {
        for child in named(root) {
            match child.kind() {
                "module_declaration" => {
                    self.model.module = field(child, "name").map(|n| self.text(n));
                    if let Some(exposing) = field(child, "exposing") {
                        for item in named(exposing) {
                            match item.kind() {
                                "exposed_value" => self.model.exposes.push(self.text(item)),
                                "double_dot" => self.model.exposes_all = true,
                                _ => {}
                            }
                        }
                    }
                }
                "import_clause" => self.import(child),
                "type_declaration" | "type_alias_declaration" => {
                    let kind = if child.kind() == "type_declaration" { "type" } else { "type_alias" };
                    let name = field(child, "name").map(|n| self.text(n)).unwrap_or_default();
                    self.declare(kind, name, None, None, child, None);
                }
                "port_annotation" => {
                    let name = field(child, "name").map(|n| self.text(n)).unwrap_or_default();
                    self.declare("port", name, None, None, child, None);
                }
                "value_declaration" => self.value(child, None, None),
                _ => {}
            }
        }
    }

    fn import(&mut self, node: Node) {
        let module = field(node, "moduleName").map(|n| self.text(n)).unwrap_or_default();
        let alias = field(node, "asClause").and_then(|a| field(a, "name")).map(|n| self.text(n));
        let mut values = Vec::new();
        let mut open = false;
        if let Some(exposing) = field(node, "exposing") {
            for item in named(exposing) {
                match item.kind() {
                    "exposed_value" => values.push(self.text(item)),
                    "double_dot" => open = true,
                    _ => {}
                }
            }
        }
        self.model.imports.push(Import { module, alias, values, open, line: Self::line(node) });
    }

    fn declare(&mut self, kind: &'static str, name: String, parent: Option<usize>, params: Option<usize>, node: Node, scope: Option<(usize, usize)>) -> usize {
        let signature = self.text(node).lines().next().unwrap_or("").trim().to_string();
        self.model.decls.push(Decl {
            kind, name, parent, params, line_start: Self::line(node), line_end: content_end(node), signature, scope, complexity: None,
        });
        self.model.decls.len() - 1
    }

    /// `name patterns = body` (top level or in a `let`).
    fn value(&mut self, node: Node, parent: Option<usize>, scope: Option<(usize, usize)>) {
        let Some(left) = field(node, "functionDeclarationLeft") else {
            // Destructuring `(a, b) = ...`: not a named value; its body may still call.
            if let Some(body) = field(node, "body") {
                self.expr(body, parent);
            }
            return;
        };
        let parts = named(left);
        let name = parts.first().map(|n| self.text(*n)).unwrap_or_default();
        let params = parts.len().saturating_sub(1);
        let kind = if parent.is_some() { "local" } else { "value" };
        let index = self.declare(kind, name, parent, Some(params), node, scope);
        if let Some(body) = field(node, "body") {
            let mut builder = ComplexityBuilder::new();
            complexity(body, &mut builder, self.source);
            self.model.decls[index].complexity = Some(builder.build());
            let patterns: Vec<Node> = left.children_by_field_name("pattern", &mut left.walk()).collect();
            self.within(&patterns, |w| w.expr(body, Some(index)));
        }
    }

    /// `visit` under the names `patterns` bind: parameters of a declaration or a lambda, the pattern of a `case`
    /// branch, a destructuring `let` binding.
    fn within(&mut self, patterns: &[Node], visit: impl FnOnce(&mut Self)) {
        let outside = self.bound.len();
        for pattern in patterns {
            self.bind(*pattern);
        }
        visit(self);
        self.bound.truncate(outside);
    }

    fn bind(&mut self, node: Node) {
        if node.kind() == "lower_pattern" {
            let name = self.text(node);
            self.bound.push(name);
            return;
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.bind(child);
        }
    }

    fn expr(&mut self, node: Node, caller: Option<usize>) {
        match node.kind() {
            "anonymous_function_expr" => {
                let params: Vec<Node> = node.children_by_field_name("param", &mut node.walk()).collect();
                self.within(&params, |w| named(node).into_iter().for_each(|child| w.expr(child, caller)));
            }
            "case_of_branch" => {
                let pattern: Vec<Node> = field(node, "pattern").into_iter().collect();
                self.within(&pattern, |w| named(node).into_iter().for_each(|child| w.expr(child, caller)));
            }
            "let_in_expr" => {
                let scope = Some((node.start_byte(), node.end_byte()));
                let mut cursor = node.walk();
                let declarations: Vec<Node> = node.children_by_field_name("valueDeclaration", &mut cursor).collect();
                let patterns: Vec<Node> = declarations.iter().filter_map(|d| field(*d, "pattern")).collect();
                self.within(&patterns, |w| {
                    for declaration in declarations {
                        w.value(declaration, caller, scope);
                    }
                    if let Some(body) = field(node, "body") {
                        w.expr(body, caller);
                    }
                });
            }
            "function_call_expr" => {
                let target = field(node, "target");
                let mut cursor = node.walk();
                let args: Vec<Node> = node.children_by_field_name("arg", &mut cursor).filter(|a| a.is_named()).collect();
                // `n-1` is a subtraction in Elm (a unary minus needs a
                // space before it); tree-sitter-elm reads it as `n (-1)`.
                let subtraction = target.zip(args.first()).is_some_and(|(t, a)| {
                    a.start_byte() == t.end_byte()
                        && (a.kind() == "negate_expr" || (a.kind() == "number_constant_expr" && self.text(*a).starts_with('-')))
                });
                if let Some(target) = target {
                    if !subtraction {
                        self.call(node, target, args.len(), caller);
                    }
                    // the applied name is the call itself, not a reference
                    if target.kind() != "value_expr" || subtraction {
                        self.expr(target, caller);
                    }
                }
                for arg in args {
                    self.expr(arg, caller);
                }
            }
            // `x |> f` and `f <| x` apply `f`; `f >> g` names both
            "bin_op_expr" => {
                let parts = named(node);
                let operators: Vec<Option<String>> =
                    parts.iter().map(|n| (n.kind() == "operator").then(|| self.text(*n).trim().to_owned())).collect();
                let mut applied: Vec<usize> = Vec::new();
                for (i, op) in operators.iter().enumerate() {
                    match op.as_deref() {
                        Some("|>") => applied.push(i + 1),
                        Some("<|") => applied.extend(i.checked_sub(1)),
                        _ => {}
                    }
                }
                for (i, part) in parts.iter().enumerate() {
                    if operators[i].is_some() {
                        continue;
                    }
                    if applied.contains(&i) && part.kind() == "value_expr" {
                        self.call(*part, *part, 1, caller);
                    } else {
                        self.expr(*part, caller);
                    }
                }
            }
            // a declaration named as a value
            "value_expr" => self.reference(node, caller),
            _ => {
                for child in named(node) {
                    self.expr(child, caller);
                }
            }
        }
    }

    /// `name` used as a value, not applied: a site with `reference` (arity 0) unless a
    /// pattern around it binds the name (a parameter, a `case` or lambda variable).
    fn reference(&mut self, node: Node, caller: Option<usize>) {
        let Some(name) = field(node, "name") else { return };
        let parts = named(name);
        let Some(last) = parts.last() else { return };
        if name.kind() != "value_qid" || last.kind() != "lower_case_identifier" {
            return;
        }
        if parts.len() == 1 && self.bound.contains(&self.text(*last)) {
            return;
        }
        let before = self.model.sites.len();
        self.call(node, node, 0, caller);
        if let Some(site) = self.model.sites.get_mut(before) {
            site.reference = true;
        }
    }

    fn call(&mut self, node: Node, target: Node, arity: usize, caller: Option<usize>) {
        if target.kind() != "value_expr" {
            return;
        }
        let Some(name) = field(target, "name") else { return };
        if name.kind() != "value_qid" {
            return; // constructors (upper_case_qid)
        }
        let parts = named(name);
        let Some(last) = parts.last() else { return };
        if last.kind() != "lower_case_identifier" {
            return;
        }
        let function = self.text(*last);
        let qualifier: Vec<String> = parts[..parts.len() - 1].iter().filter(|p| p.kind() == "upper_case_identifier").map(|p| self.text(*p)).collect();
        let qualifier = (!qualifier.is_empty()).then(|| qualifier.join("."));
        let mut candidates: Vec<String> = qualifier
            .as_ref()
            .map(|q| self.model.imports.iter().filter(|i| i.alias.as_deref() == Some(q.as_str())).map(|i| i.module.clone()).collect())
            .unwrap_or_default();
        let module = match &qualifier {
            Some(q) => Some(candidates.first().cloned().unwrap_or_else(|| q.clone())),
            // a name bound by a pattern around the site hides the imports
            None if self.bound.contains(&function) => None,
            None => self.model.imports.iter().find(|i| i.values.contains(&function)).map(|i| i.module.clone()),
        };
        let open = if qualifier.is_none() && module.is_none() && !self.bound.contains(&function) {
            self.model.imports.iter().filter(|i| i.open).map(|i| i.module.clone()).collect()
        } else {
            Vec::new()
        };
        if candidates.len() < 2 {
            candidates.clear();
        }
        self.model.sites.push(Site {
            caller,
            name: function,
            qualifier,
            module,
            candidates,
            arity,
            line: Self::line(target),
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
            resolution: Err("unresolved"),
            reference: false,
            open,
        });
    }
}

/// Cyclomatic complexity: case/if branches, scopes and boolean operators.
fn complexity(node: Node, builder: &mut ComplexityBuilder, source: &[u8]) {
    match node.kind() {
        "case_of_expr" | "if_else_expr" => {
            builder.add_branch();
            builder.enter_scope();
        }
        "case_of_branch" => builder.add_branch(),
        "let_in_expr" => builder.enter_scope(),
        "operator_identifier" => {
            if matches!(node.utf8_text(source).unwrap_or(""), "&&" | "||") {
                builder.add_logical_operator();
            }
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        complexity(child, builder, source);
    }
    if matches!(node.kind(), "case_of_expr" | "if_else_expr" | "let_in_expr") {
        builder.exit_scope();
    }
}

fn resolve(model: &mut Model) {
    let own = model.module.clone();
    let top: HashMap<&str, Vec<usize>> = model.decls.iter().enumerate().filter(|(_, d)| d.parent.is_none() && !d.is_type()).fold(
        HashMap::new(),
        |mut m, (i, d)| {
            m.entry(d.name.as_str()).or_default().push(i);
            m
        },
    );
    let locals: HashMap<&str, Vec<usize>> = model.decls.iter().enumerate().filter(|(_, d)| d.kind == "local").fold(HashMap::new(), |mut m, (i, d)| {
        m.entry(d.name.as_str()).or_default().push(i);
        m
    });
    let resolutions: Vec<Result<usize, &'static str>> = model
        .sites
        .iter()
        .map(|site| {
            // A qualifier naming this module (`P.k` in module P) is a top-level value.
            let own_module = site.module.is_some() && site.module == own;
            if site.module.is_some() && !own_module {
                return Err("other_module");
            }
            if site.qualifier.is_none() {
                // `let` values whose scope contains the site (innermost first).
                let local = locals
                    .get(site.name.as_str())
                    .into_iter()
                    .flatten()
                    .map(|i| (*i, &model.decls[*i]))
                    .filter(|(_, d)| d.scope.is_some_and(|(s, e)| s <= site.start_byte && site.start_byte < e))
                    .max_by_key(|(_, d)| d.scope.map(|(s, _)| s))
                    .map(|(i, _)| i);
                if let Some(local) = local {
                    return Ok(local);
                }
            }
            match top.get(site.name.as_str()).map(Vec::as_slice) {
                Some([one]) => Ok(*one),
                Some(_) => Err("ambiguous"),
                None if site.qualifier.is_none() => Err("imported_or_parameter"),
                None => Err("not_in_module"),
            }
        })
        .collect();
    for (site, resolution) in model.sites.iter_mut().zip(resolutions) {
        site.resolution = resolution;
    }
}

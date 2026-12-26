// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// Terraform entities and
// sites of an HCL file from the tree-sitter-hcl AST. Entities are the top-level blocks
// with a Terraform address (resource, data, ephemeral, variable, output, module,
// provider) and the attributes of `locals`; sites are the variable traversals of every
// expression with the rules of HCL's `Expression.Variables()` (a traversal is the root
// variable and its static `.attr`/`[literal]` steps; `for` variables are local,
// identifier object keys literal) minus the iterators of `dynamic` blocks inside their
// `content`, and every function call. Addresses resolve per directory in the
// cross-file bindings (`hcl_bindings`).

use serde::Serialize;
use tree_sitter::Node;

#[derive(Debug, Clone)]
pub struct Entity {
    /// resource | data | ephemeral | variable | output | module | local | provider
    pub kind: &'static str,
    /// Terraform address (`aws_vpc.this`, `var.cidr`, `local.tags`, `module.vpc`, …).
    pub address: String,
    /// the simple name, the last label of the address (`this`, `cidr`, `tags`, `vpc`;
    /// a provider's alias, else its name).
    pub name: String,
    pub line_start: usize,
    pub line_end: usize,
    pub start_byte: usize,
    /// `module` blocks: the `source` string.
    pub source: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Site {
    #[serde(skip)]
    pub caller: Option<usize>,
    /// `traversal` | `call`
    pub kind: &'static str,
    /// Root variable or function name.
    pub name: String,
    /// Static steps after the root (`.attr`, `[0]`, `["k"]`).
    pub steps: Vec<String>,
    pub line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
}

#[derive(Debug, Default)]
pub struct Model {
    pub entities: Vec<Entity>,
    pub sites: Vec<Site>,
}

fn children<'n>(node: Node<'n>) -> Vec<Node<'n>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

fn named<'n>(node: Node<'n>) -> Vec<Node<'n>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect()
}

struct Walker<'a> {
    source: &'a [u8],
    model: Model,
    /// Static steps the grammar put after an operation (`var.a && var.b` parses as
    /// `(var.a && var).b`): they belong to the traversal ending where the operation ends.
    suffix: Option<(usize, Vec<String>, usize)>,
}

pub fn analyze(root: Node, source: &[u8], terraform: bool) -> Model {
    let mut walker = Walker { source, model: Model::default(), suffix: None };
    let body = named(root).into_iter().find(|n| n.kind() == "body");
    if let Some(body) = body {
        walker.top(body, terraform);
    }
    walker.model
}

impl<'a> Walker<'a> {
    fn text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    /// A block label: quoted string or identifier.
    fn label(&self, node: Node) -> Option<String> {
        match node.kind() {
            "identifier" => Some(self.text(node)),
            "string_lit" => Some(named(node).into_iter().filter(|c| c.kind() == "template_literal").map(|c| self.text(c)).collect()),
            _ => None,
        }
    }

    fn entity(&mut self, kind: &'static str, address: String, name: String, node: Node, source: Option<String>) -> usize {
        self.model.entities.push(Entity {
            kind,
            address,
            name,
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            start_byte: node.start_byte(),
            source,
        });
        self.model.entities.len() - 1
    }

    fn top(&mut self, body: Node, terraform: bool) {
        for item in named(body) {
            match item.kind() {
                "attribute" => self.attribute(item, None, &[]),
                "block" => {
                    let parts = children(item);
                    let block_type = parts.first().map(|n| self.text(*n)).unwrap_or_default();
                    let labels: Vec<String> = parts.iter().skip(1).take_while(|n| n.kind() != "block_start").filter_map(|n| self.label(*n)).collect();
                    let inner = parts.iter().find(|n| n.kind() == "body").copied();
                    if terraform && block_type == "locals" {
                        for attr in inner.map(named).unwrap_or_default() {
                            match attr.kind() {
                                "attribute" => {
                                    let name = named(attr).first().map(|n| self.text(*n)).unwrap_or_default();
                                    let index = self.entity("local", format!("local.{name}"), name.clone(), attr, None);
                                    self.attribute(attr, Some(index), &[]);
                                }
                                "block" => self.block(attr, None, &[]),
                                _ => {}
                            }
                        }
                        continue;
                    }
                    let entity = if terraform { self.terraform_entity(&block_type, &labels, item, inner) } else { None };
                    if let Some(inner) = inner {
                        self.body(inner, entity, &[]);
                    }
                }
                _ => {}
            }
        }
    }

    fn terraform_entity(&mut self, block_type: &str, labels: &[String], node: Node, body: Option<Node>) -> Option<usize> {
        let (kind, address, name) = match (block_type, labels) {
            ("resource", [t, n, ..]) => ("resource", format!("{t}.{n}"), n.clone()),
            ("data", [t, n, ..]) => ("data", format!("data.{t}.{n}"), n.clone()),
            ("ephemeral", [t, n, ..]) => ("ephemeral", format!("ephemeral.{t}.{n}"), n.clone()),
            ("variable", [n, ..]) => ("variable", format!("var.{n}"), n.clone()),
            ("output", [n, ..]) => ("output", format!("output.{n}"), n.clone()),
            ("module", [n, ..]) => ("module", format!("module.{n}"), n.clone()),
            ("provider", [p, ..]) => {
                let alias = body.and_then(|b| self.string_attribute(b, "alias"));
                match alias {
                    Some(a) => ("provider", format!("provider.{p}.{a}"), a),
                    None => ("provider", format!("provider.{p}"), p.clone()),
                }
            }
            _ => return None,
        };
        let source = if kind == "module" { body.and_then(|b| self.string_attribute(b, "source")) } else { None };
        Some(self.entity(kind, address, name, node, source))
    }

    /// The value of `name = "literal"` in a body.
    fn string_attribute(&self, body: Node, name: &str) -> Option<String> {
        for attr in named(body).into_iter().filter(|a| a.kind() == "attribute") {
            let parts = named(attr);
            if parts.first().map(|n| self.text(*n)).as_deref() != Some(name) {
                continue;
            }
            let expr = parts.get(1)?;
            let literal = named(*expr).into_iter().next()?;
            let template = match literal.kind() {
                "literal_value" => named(literal).into_iter().next()?,
                "template_expr" => named(literal).into_iter().next()?,
                _ => return None,
            };
            let pieces = named(template);
            if pieces.iter().any(|p| !matches!(p.kind(), "template_literal" | "quoted_template_start" | "quoted_template_end")) {
                return None;
            }
            return Some(pieces.into_iter().filter(|p| p.kind() == "template_literal").map(|p| self.text(p)).collect());
        }
        None
    }

    fn body(&mut self, body: Node, caller: Option<usize>, hidden: &[String]) {
        for item in named(body) {
            match item.kind() {
                "attribute" => self.attribute(item, caller, hidden),
                "block" => self.block(item, caller, hidden),
                _ => {}
            }
        }
    }

    /// Nested block; `dynamic "X"` hides its iterator (X or `iterator`) in `content`.
    fn block(&mut self, node: Node, caller: Option<usize>, hidden: &[String]) {
        let parts = children(node);
        let block_type = parts.first().map(|n| self.text(*n)).unwrap_or_default();
        let labels: Vec<String> = parts.iter().skip(1).take_while(|n| n.kind() != "block_start").filter_map(|n| self.label(*n)).collect();
        let Some(inner) = parts.iter().find(|n| n.kind() == "body").copied() else { return };
        if block_type != "dynamic" || labels.is_empty() {
            self.body(inner, caller, hidden);
            return;
        }
        let mut iterator = labels[0].clone();
        for item in named(inner) {
            if item.kind() == "attribute" {
                let p = named(item);
                if p.first().map(|n| self.text(*n)).as_deref() == Some("iterator") {
                    if let Some(name) = p.get(1).and_then(|e| self.bare_variable(*e)) {
                        iterator = name;
                    }
                    continue;
                }
                self.attribute(item, caller, hidden);
            }
        }
        let mut scoped = hidden.to_vec();
        scoped.push(iterator);
        for item in named(inner).into_iter().filter(|i| i.kind() == "block") {
            let first = named(item).first().map(|n| self.text(*n));
            if first.as_deref() == Some("content") {
                if let Some(body) = named(item).into_iter().find(|n| n.kind() == "body") {
                    self.body(body, caller, &scoped);
                }
            } else {
                self.block(item, caller, hidden);
            }
        }
    }

    /// `x` as an expression with nothing else: its name.
    fn bare_variable(&self, expr: Node) -> Option<String> {
        let parts = named(expr);
        match parts.as_slice() {
            [v] if v.kind() == "variable_expr" => Some(self.text(*v)),
            _ => None,
        }
    }

    fn attribute(&mut self, node: Node, caller: Option<usize>, hidden: &[String]) {
        if let Some(expr) = named(node).into_iter().find(|n| n.kind() == "expression") {
            self.expr(expr, caller, hidden);
        }
    }

    fn push(&mut self, caller: Option<usize>, kind: &'static str, name: String, mut steps: Vec<String>, start: Node, mut end_byte: usize) {
        if kind == "traversal" && self.suffix.as_ref().is_some_and(|(at, _, _)| *at == end_byte) {
            let (_, more, end) = self.suffix.take().unwrap();
            steps.extend(more);
            end_byte = end;
        }
        self.model.sites.push(Site {
            caller,
            kind,
            name,
            steps,
            line: start.start_position().row + 1,
            start_byte: start.start_byte(),
            end_byte,
        });
    }

    /// A static traversal step: `.attr`, `[literal]`, legacy `.0`.
    fn step(&self, node: Node) -> Option<String> {
        match node.kind() {
            "get_attr" => named(node).first().map(|i| format!(".{}", self.text(*i))),
            "index" => {
                let inner = named(node).into_iter().next()?;
                match inner.kind() {
                    "legacy_index" => Some(format!("[{}]", self.text(inner).trim_start_matches('.'))),
                    "new_index" => {
                        let key = named(inner).into_iter().next()?;
                        let literal = named(key);
                        match literal.as_slice() {
                            [l] if l.kind() == "literal_value" => {
                                let value = named(*l).into_iter().next()?;
                                match value.kind() {
                                    "numeric_lit" => Some(format!("[{}]", self.text(value))),
                                    "string_lit" => {
                                        let pieces = named(value);
                                        if pieces.iter().all(|p| matches!(p.kind(), "template_literal" | "quoted_template_start" | "quoted_template_end")) {
                                            let s: String = pieces.into_iter().filter(|p| p.kind() == "template_literal").map(|p| self.text(p)).collect();
                                            Some(format!("[{s:?}]"))
                                        } else {
                                            None
                                        }
                                    }
                                    _ => None,
                                }
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Siblings in order: a variable followed by its static steps is one traversal (the
    /// grammar nests postfix steps under `expression` or beside the variable in operations).
    fn sequence(&mut self, parts: &[Node], caller: Option<usize>, hidden: &[String]) {
        let mut i = 0;
        while i < parts.len() {
            let first = parts[i];
            if first.kind() == "variable_expr" {
                let name = self.text(first);
                let mut steps = Vec::new();
                let mut end = first.end_byte();
                i += 1;
                while i < parts.len() {
                    match self.step(parts[i]) {
                        Some(s) => {
                            steps.push(s);
                            end = parts[i].end_byte();
                            i += 1;
                        }
                        None => break,
                    }
                }
                if !hidden.contains(&name) {
                    self.push(caller, "traversal", name, steps, first, end);
                }
                continue;
            }
            i += 1;
            if matches!(first.kind(), "operation" | "binary_operation" | "unary_operation") {
                let mut steps = Vec::new();
                let mut end = first.end_byte();
                while i < parts.len() {
                    match self.step(parts[i]) {
                        Some(s) => {
                            steps.push(s);
                            end = parts[i].end_byte();
                            i += 1;
                        }
                        None => break,
                    }
                }
                if steps.is_empty() {
                    // An enclosing suffix still belongs to the rightmost operand.
                    self.expr(first, caller, hidden);
                } else {
                    let outer = self.suffix.replace((first.end_byte(), steps, end));
                    self.expr(first, caller, hidden);
                    self.suffix = outer;
                }
                continue;
            }
            self.expr(first, caller, hidden);
        }
    }

    fn expr(&mut self, node: Node, caller: Option<usize>, hidden: &[String]) {
        match node.kind() {
            "function_call" => {
                let parts = named(node);
                if let Some(name) = parts.first().filter(|n| n.kind() == "identifier") {
                    self.push(caller, "call", self.text(*name), Vec::new(), *name, name.end_byte());
                }
                for p in parts.iter().skip(1) {
                    self.expr(*p, caller, hidden);
                }
            }
            "object_elem" => {
                // An identifier key is a literal (HCL), any other key an expression.
                if let Some(key) = node.child_by_field_name("key") {
                    if self.bare_variable(key).is_none() {
                        self.expr(key, caller, hidden);
                    }
                }
                if let Some(val) = node.child_by_field_name("val") {
                    self.expr(val, caller, hidden);
                }
            }
            "for_tuple_expr" | "for_object_expr" => {
                let parts = named(node);
                let mut scoped = hidden.to_vec();
                for p in &parts {
                    if p.kind() == "for_intro" {
                        for c in named(*p) {
                            match c.kind() {
                                "identifier" => scoped.push(self.text(c)),
                                // The collection is evaluated outside the `for` scope.
                                _ => self.expr(c, caller, hidden),
                            }
                        }
                    }
                }
                for p in parts.iter().filter(|p| p.kind() != "for_intro") {
                    self.expr(*p, caller, &scoped);
                }
            }
            "template_for" => {
                let parts = named(node);
                let mut scoped = hidden.to_vec();
                for p in &parts {
                    if p.kind() == "template_for_start" {
                        for c in named(*p) {
                            match c.kind() {
                                "identifier" => scoped.push(self.text(c)),
                                _ => self.expr(c, caller, hidden),
                            }
                        }
                    }
                }
                for p in parts.iter().filter(|p| p.kind() != "template_for_start") {
                    self.expr(*p, caller, &scoped);
                }
            }
            "variable_expr" => self.sequence(&[node], caller, hidden),
            "identifier" | "literal_value" | "comment" | "template_literal" => {}
            _ => {
                let parts = named(node);
                self.sequence(&parts, caller, hidden);
            }
        }
    }
}

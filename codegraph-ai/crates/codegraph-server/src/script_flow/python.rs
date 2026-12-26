// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Python lowered to [`super::ir`].
use super::flow::{Group, Jump, Part, Role, Round};
use super::ir::*;
use super::lower::*;
use codegraph_parser_api::tree_sitter::{Node, Parser};
use std::collections::HashMap;

const MAX_DEPTH: usize = 300;

pub(super) fn lower(path: &str, src: Vec<u8>) -> Option<Unit> {
    let mut parser = Parser::new();
    parser.set_language(&codegraph_python::tree_sitter_language()).ok()?;
    let tree = parser.parse(&src, None).filter(|t| src.len() < 1 << 16 || crate::watcher::type_flow::readable(t))?;
    let mut l = Lower::new(path, Lang::Python, src);
    l.u.is_module = true;
    l.py_block(tree.root_node());
    l.py_class_parameters();
    l.u.order = super::flow::Order::of(&l.u.blocks, &l.u.jumps);
    Some(l.u)
}

/// The statement never lets the next one of its block run.
fn leaves(n: Node) -> bool {
    match n.kind() {
        "return_statement" | "raise_statement" | "continue_statement" | "break_statement" => true,
        "block" => kids(n).into_iter().any(leaves),
        "with_statement" | "else_clause" | "elif_clause" => child(n, "body").or_else(|| child(n, "consequence")).is_some_and(leaves),
        "if_statement" => {
            let rest: Vec<Node> = kids(n).into_iter().filter(|k| matches!(k.kind(), "elif_clause" | "else_clause")).collect();
            rest.iter().any(|k| k.kind() == "else_clause") && child(n, "consequence").is_some_and(leaves) && rest.into_iter().all(leaves)
        }
        _ => false,
    }
}

/// The place stands in the body of a `try` with an `except`.
fn caught(n: Node) -> bool {
    let mut at = n;
    while let Some(up) = at.parent().filter(|p| !matches!(p.kind(), "function_definition" | "lambda")) {
        if up.kind() == "try_statement" && child(up, "body") == Some(at) && kids(up).iter().any(|k| matches!(k.kind(), "except_clause" | "except_group_clause")) {
            return true;
        }
        at = up;
    }
    false
}

fn dunder(op: &str) -> Option<&'static str> {
    Some(match op {
        "+" => "__add__",
        "-" => "__sub__",
        "*" => "__mul__",
        "/" => "__truediv__",
        "//" => "__floordiv__",
        "%" => "__mod__",
        "@" => "__matmul__",
        "**" => "__pow__",
        "|" => "__or__",
        "&" => "__and__",
        "^" => "__xor__",
        "<<" => "__lshift__",
        ">>" => "__rshift__",
        _ => return None,
    })
}

impl Lower {
    fn py_block(&mut self, n: Node) {
        for k in kids(n) {
            self.py_stmt(k);
        }
    }

    /// One of the regions of a statement.
    fn py_part(&mut self, n: Node, group: u32, part: Part) {
        self.region(n.start_byte(), BlockKind::Cond, Role::In(group, part), |l| l.py_block(n));
    }

    /// `else` of a loop.
    fn py_loop_else(&mut self, n: Node, group: u32) {
        if let Some(rest) = child(n, "alternative") {
            self.py_part(child(rest, "body").unwrap_or(rest), group, Part::Else);
        }
    }

    fn py_stmt(&mut self, n: Node) {
        if self.depth > MAX_DEPTH {
            return;
        }
        self.depth += 1;
        self.py_stmt_inner(n);
        self.depth -= 1;
    }

    fn py_stmt_inner(&mut self, n: Node) {
        match n.kind() {
            "block" | "module" => self.py_block(n),
            "expression_statement" => self.py_block(n),
            "assignment" => {
                self.py_assignment(n);
            }
            "augmented_assignment" => {
                if let Some(right) = child(n, "right") {
                    self.py_expr(right);
                }
                if let Some(left) = child(n, "left") {
                    self.py_target(left, Vec::new(), &Source::Opaque, n.end_byte());
                }
            }
            "return_statement" => {
                let value = kids(n).first().map(|v| self.py_expr(*v)).unwrap_or_else(|| self.put(n, E::Null));
                if let Some(f) = self.func {
                    let func = &mut self.u.funcs[f as usize];
                    func.returns.push(value);
                    if matches!(func.name.as_str(), "__exit__" | "__aexit__") && kids(n).first().is_some_and(|v| !matches!(v.kind(), "none" | "false")) {
                        func.swallows = true;
                    }
                }
                self.jump(n, Jump::Return);
            }
            "if_statement" => self.py_if(n),
            "while_statement" => {
                let Some(cond) = child(n, "condition") else { return };
                let tests = self.py_tests(cond, true);
                let round = if matches!(self.text(cond).as_str(), "True" | "1") { Round::Endless } else { Round::While };
                let group = self.group(Group::Loop);
                self.region(cond.start_byte(), BlockKind::Loop, Role::In(group, Part::Loop(round)), |l| {
                    if round == Round::While {
                        l.region(cond.start_byte(), BlockKind::Plain, Role::Test, |l| l.py_expr(cond));
                    }
                    if let Some(body) = child(n, "body") {
                        l.add_facts(&tests, body.start_byte(), body.end_byte());
                        l.py_block(body);
                    }
                });
                self.py_loop_else(n, group);
            }
            "for_statement" => {
                let (Some(left), Some(right)) = (child(n, "left"), child(n, "right")) else { return };
                let value = self.py_expr(right);
                let group = self.group(Group::Loop);
                self.region(right.end_byte(), BlockKind::Loop, Role::In(group, Part::Loop(Round::While)), |l| {
                    l.py_target(left, Vec::new(), &Source::Iter(value), right.end_byte());
                    if let Some(body) = child(n, "body") {
                        l.py_block(body);
                    }
                });
                self.py_loop_else(n, group);
            }
            "with_statement" => {
                let is_async = has_token(n, "async");
                let clause = kids(n).into_iter().find(|k| k.kind() == "with_clause");
                let mut items: Vec<Node> = clause.map(kids).unwrap_or_default();
                items.retain(|k| k.kind() == "with_item");
                let mut objects = Vec::new();
                for item in items {
                    let Some(value) = child(item, "value") else { continue };
                    objects.push(self.py_with_item(value, is_async));
                }
                if let Some(body) = child(n, "body") {
                    self.region(body.start_byte(), BlockKind::Cond, Role::With(objects), |l| l.py_block(body));
                }
            }
            "try_statement" => {
                let group = self.group(Group::Try);
                if let Some(body) = child(n, "body") {
                    self.py_part(body, group, Part::Body);
                }
                for k in kids(n) {
                    match k.kind() {
                        "except_clause" | "except_group_clause" => self.region(k.start_byte(), BlockKind::Cond, Role::In(group, Part::Handler), |l| l.py_except(k)),
                        "else_clause" => self.py_part(child(k, "body").unwrap_or(k), group, Part::Else),
                        "finally_clause" => self.region(k.start_byte(), BlockKind::Plain, Role::In(group, Part::Finally), |l| l.py_block(k)),
                        _ => {}
                    }
                }
            }
            "match_statement" => self.py_match(n),
            "function_definition" => self.py_function(n, &[]),
            "class_definition" => self.py_class(n, &[]),
            "decorated_definition" => {
                let decorators: Vec<Node> = kids(n).into_iter().filter(|k| k.kind() == "decorator").collect();
                for d in &decorators {
                    // a decorator keeps its own edge
                    for k in kids(*d) {
                        self.py_quiet(k);
                    }
                }
                match child(n, "definition") {
                    Some(d) if d.kind() == "function_definition" => self.py_function(d, &decorators),
                    Some(d) if d.kind() == "class_definition" => self.py_class(d, &decorators),
                    _ => {}
                }
            }
            "import_statement" | "import_from_statement" | "future_import_statement" => self.py_import(n),
            "global_statement" | "nonlocal_statement" => {}
            "delete_statement" => {
                // a deleted name holds nothing
                for k in kids(n) {
                    let names = if k.kind() == "expression_list" { kids(k) } else { vec![k] };
                    for name in names {
                        self.py_target(name, Vec::new(), &Source::Value(None, None), n.end_byte());
                    }
                }
            }
            "assert_statement" => {
                let parts = kids(n);
                for k in &parts {
                    self.py_expr(*k);
                }
                if let Some(cond) = parts.first() {
                    let tests = self.py_tests(*cond, true);
                    let to = n.parent().map_or(n.end_byte(), |p| p.end_byte());
                    self.add_facts(&tests, n.end_byte(), to);
                }
            }
            "type_alias_statement" => {
                if let (Some(left), Some(right)) = (child(n, "left"), child(n, "right")) {
                    let ty = self.py_type(right);
                    let name = self.text(left);
                    let scope = self.scope;
                    if name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                        self.bind_in(scope, &name, B::Alias { ty, params: Vec::new(), scope }, n.end_byte(), false);
                    } else {
                        self.py_block_exprs(n);
                        let head: String = name.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                        self.bind_in(scope, &head, B::Opaque, n.end_byte(), false);
                    }
                }
            }
            "raise_statement" => {
                self.py_block_exprs(n);
                self.jump(n, Jump::Raise);
            }
            "break_statement" => self.jump(n, Jump::Break(None)),
            "continue_statement" => self.jump(n, Jump::Continue(None)),
            "comment" | "pass_statement" => {}
            // an unknown statement, or an expression in statement position
            "ERROR" | "print_statement" | "exec_statement" => self.py_block(n),
            _ => {
                self.py_expr(n);
            }
        }
    }

    fn py_block_exprs(&mut self, n: Node) {
        for k in kids(n) {
            self.py_expr(k);
        }
    }

    fn py_if(&mut self, n: Node) {
        let Some(cond) = child(n, "condition") else { return };
        self.py_expr(cond);
        let positive = self.py_tests(cond, true);
        let mut negative = self.py_tests(cond, false);
        let Some(body) = child(n, "consequence") else { return };
        self.add_facts(&positive, body.start_byte(), body.end_byte());
        let test: String = self.text(cond).chars().filter(|c| !c.is_whitespace() && *c != '(' && *c != ')').collect();
        let main = self.u.blocks.len();
        let group = self.group(Group::Choice { exhaustive: kids(n).iter().any(|k| k.kind() == "else_clause") });
        self.py_part(body, group, Part::Arm);
        self.u.blocks[main].main = matches!(test.replace('\'', "\"").as_str(), "__name__==\"__main__\"" | "\"__main__\"==__name__");
        let first = negative.clone();
        let mut all_leave = leaves(body);
        let others_leave = kids(n).into_iter().filter(|k| matches!(k.kind(), "elif_clause" | "else_clause")).all(leaves);
        let mut has_else = false;
        for k in kids(n) {
            match k.kind() {
                "elif_clause" => {
                    self.add_facts(&negative, k.start_byte(), k.end_byte());
                    if let Some(c) = child(k, "condition") {
                        self.region(c.start_byte(), BlockKind::Cond, Role::In(group, Part::Test), |l| {
                            l.py_expr(c);
                        });
                        let positive = self.py_tests(c, true);
                        negative.extend(self.py_tests(c, false));
                        if let Some(b) = child(k, "consequence") {
                            self.add_facts(&positive, b.start_byte(), b.end_byte());
                            self.py_part(b, group, Part::Arm);
                            all_leave &= leaves(b);
                        }
                    }
                }
                "else_clause" => {
                    has_else = true;
                    self.add_facts(&negative, k.start_byte(), k.end_byte());
                    self.py_part(child(k, "body").unwrap_or(k), group, Part::Arm);
                }
                _ => {}
            }
        }
        // `if not isinstance(x, C): return`: the rest of the block runs only with the test failed
        let to = n.parent().map_or(n.end_byte(), |p| p.end_byte());
        if all_leave && !has_else {
            self.add_facts(&negative, n.end_byte(), to);
        } else if leaves(body) {
            self.add_facts_since(&first, body.end_byte(), n.end_byte(), to);
        } else if others_leave && has_else {
            // `if isinstance(x, C): … else: raise`
            self.add_facts_since(&positive, body.start_byte(), n.end_byte(), to);
        }
    }

    fn py_with_item(&mut self, value: Node, is_async: bool) -> ExprId {
        if value.kind() == "as_pattern" {
            let parts = kids(value);
            if let (Some(v), Some(alias)) = (parts.first(), child(value, "alias")) {
                let source = self.py_expr(*v);
                let target = kids(alias).into_iter().next().unwrap_or(alias);
                self.py_target(target, Vec::new(), &Source::With(source, is_async), value.end_byte());
                return source;
            }
        }
        self.py_expr(value)
    }

    fn py_except(&mut self, n: Node) {
        for k in kids(n) {
            if k.kind() == "block" {
                self.py_block(k);
                continue;
            }
            if k.kind() == "as_pattern" {
                let parts = kids(k);
                let alias = child(k, "alias").map(|a| kids(a).into_iter().next().unwrap_or(a));
                let value = parts.first().map(|v| self.py_expr(*v));
                if let (Some(value), Some(alias)) = (value, alias) {
                    let caught = if n.kind() == "except_clause" { E::InstOf(value) } else { E::Unknown };
                    let caught = self.put(k, caught);
                    self.py_target(alias, Vec::new(), &Source::Value(None, Some(caught)), k.end_byte());
                    // the name is deleted when the clause ends
                    if alias.kind() == "identifier" {
                        self.py_target(alias, Vec::new(), &Source::Value(None, None), n.end_byte());
                    }
                }
                continue;
            }
            self.py_expr(k);
        }
    }

    fn py_match(&mut self, n: Node) {
        let Some(subject_node) = child(n, "subject") else { return };
        let subject = self.py_expr(subject_node);
        let key = self.py_key(subject_node);
        let Some(body) = child(n, "body") else { return };
        let clauses: Vec<Node> = kids(body).into_iter().filter(|k| k.kind() == "case_clause").collect();
        // `case _:`, `case other:`
        let exhaustive = clauses.iter().any(|c| child(*c, "guard").is_none() && {
            let patterns: Vec<Node> = kids(*c).into_iter().filter(|k| k.kind() == "case_pattern").collect();
            matches!(patterns[..], [p] if !self.text(p).is_empty() && self.text(p).chars().all(|c| c.is_alphanumeric() || c == '_')
                && kids(p).first().is_none_or(|k| matches!(k.kind(), "dotted_name" | "identifier")))
        });
        let group = self.group(Group::Choice { exhaustive });
        for clause in clauses {
            let consequence = child(clause, "consequence");
            let guard = child(clause, "guard");
            let part = if guard.is_some() { Part::Guard } else { Part::Arm };
            self.region(clause.start_byte(), BlockKind::Cond, Role::In(group, part), |l| {
                let patterns: Vec<Node> = kids(clause).into_iter().filter(|k| k.kind() == "case_pattern").collect();
                for p in &patterns {
                    let single = patterns.len() == 1;
                    let classes = l.py_pattern(*p, single.then_some(subject));
                    if let (true, Some(classes), Some(key), Some(end)) = (single, classes, &key, consequence) {
                        let from = p.end_byte();
                        l.add_facts(&[(key.clone(), Check::Is(classes, true))], from, end.end_byte());
                    }
                }
                match (guard, consequence) {
                    (Some(guard), _) => l.py_block_exprs(guard),
                    (None, Some(b)) => l.py_block(b),
                    _ => {}
                }
            });
            if let (Some(_), Some(b)) = (guard, consequence) {
                self.py_part(b, group, Part::Arm);
            }
        }
    }

    /// Binds the captures of a pattern; the classes it tests when it is a class pattern.
    fn py_pattern(&mut self, n: Node, subject: Option<ExprId>) -> Option<Vec<ExprId>> {
        let scope = self.owner_scope();
        let at = n.end_byte();
        match n.kind() {
            "case_pattern" => {
                let inner = kids(n).into_iter().next()?;
                self.py_pattern(inner, subject)
            }
            "as_pattern" => {
                let parts = kids(n);
                let alias = parts.iter().rev().find(|k| k.kind() == "identifier" || k.kind() == "as_pattern_target").copied();
                let classes = parts.first().and_then(|p| self.py_pattern(*p, subject));
                if let Some(alias) = alias {
                    let kind = match &classes {
                        Some(classes) => {
                            let alternatives: Vec<ExprId> = classes.iter().map(|c| self.put(n, E::InstOf(*c))).collect();
                            let value = self.put(n, E::Alt(alternatives));
                            B::Value { ty: None, value: Some(value), path: Vec::new() }
                        }
                        None => B::Opaque,
                    };
                    let name = self.text(alias);
                    self.bind_in(scope, &name, kind, at, false);
                }
                classes
            }
            "union_pattern" => {
                let mut all = Some(Vec::new());
                for k in kids(n) {
                    let one = self.py_pattern(k, None);
                    all = all.zip(one).map(|(mut a, b): (Vec<ExprId>, Vec<ExprId>)| {
                        a.extend(b);
                        a
                    });
                }
                all.filter(|a| !a.is_empty())
            }
            "class_pattern" => {
                let parts = kids(n);
                let class = self.py_expr(*parts.first()?);
                for p in &parts[1..] {
                    let inner = if p.kind() == "case_pattern" { kids(*p).into_iter().next().unwrap_or(*p) } else { *p };
                    if inner.kind() == "keyword_pattern" {
                        let pair = kids(inner);
                        if let [name, value] = pair[..] {
                            let attr = self.text(name);
                            let object = self.put(inner, E::InstOf(class));
                            let member = self.put(inner, E::Attr(object, attr));
                            self.py_pattern(value, Some(member));
                            continue;
                        }
                    }
                    self.py_pattern(inner, None);
                }
                Some(vec![class])
            }
            "dotted_name" => {
                let parts = kids(n);
                if let [name] = parts[..] {
                    let name = self.text(name);
                    if name != "_" {
                        let kind = match subject {
                            Some(value) => B::Value { ty: None, value: Some(value), path: Vec::new() },
                            None => B::Opaque,
                        };
                        self.bind_in(scope, &name, kind, at, false);
                    }
                }
                None
            }
            "identifier" => {
                let name = self.text(n);
                self.bind_in(scope, &name, B::Opaque, at, false);
                None
            }
            _ => {
                for k in kids(n) {
                    self.py_pattern(k, None);
                }
                None
            }
        }
    }

    fn py_import(&mut self, n: Node) {
        let scope = self.scope;
        let at = n.end_byte();
        if n.kind() == "import_statement" {
            for k in kids(n) {
                if k.kind() == "aliased_import" {
                    let (Some(name), Some(alias)) = (child(k, "name"), child(k, "alias")) else { continue };
                    let (module, alias) = (self.text(name), self.text(alias));
                    self.bind_in(scope, &alias, B::Import { module, name: None }, at, false);
                } else {
                    let module = self.text(k);
                    let head = module.split('.').next().unwrap_or("").to_owned();
                    if module.contains('.') {
                        self.u.submodules.push(module.clone());
                    }
                    self.bind_in(scope, &head.clone(), B::Import { module: head, name: None }, at, false);
                }
            }
            return;
        }
        let module_node = child(n, "module_name");
        let module = if n.kind() == "future_import_statement" { "__future__".to_owned() } else { module_node.map(|m| self.text(m)).unwrap_or_default() };
        for k in kids(n) {
            if Some(k) == module_node {
                continue;
            }
            match k.kind() {
                "wildcard_import" => {
                    let block = self.block;
                    self.u.stars.push(StarImport { module: module.clone(), at: at as u32, block });
                }
                "aliased_import" => {
                    let (Some(name), Some(alias)) = (child(k, "name"), child(k, "alias")) else { continue };
                    let (name, alias) = (self.text(name), self.text(alias));
                    self.bind_in(scope, &alias, B::Import { module: module.clone(), name: Some(name) }, at, false);
                }
                "dotted_name" | "identifier" => {
                    let name = self.text(k);
                    self.bind_in(scope, &name.clone(), B::Import { module: module.clone(), name: Some(name) }, at, false);
                }
                _ => {}
            }
        }
    }

    fn py_assignment(&mut self, n: Node) -> Option<ExprId> {
        let ty = child(n, "type").map(|t| self.py_type(t));
        let value = child(n, "right").map(|r| if r.kind() == "assignment" { self.py_assignment(r).unwrap_or_else(|| self.put(r, E::Unknown)) } else { self.py_expr(r) });
        if let (Some(ty), Some(value)) = (ty, value) {
            if let E::Func(f) = self.u.expr(value).kind {
                self.u.funcs[f as usize].context = Context::Typed(ty);
            }
        }
        if let (None, Some(value), Some(right)) = (ty, value, child(n, "right")) {
            if right.kind() == "subscript" || right.kind() == "binary_operator" && has_token(right, "|") {
                let written = self.py_type(right);
                self.u.alias_types.insert(value, written);
            }
        }
        if self.scope == 0 && child(n, "left").is_some_and(|l| self.text(l) == "__all__") {
            let names: Option<Vec<String>> = child(n, "right").filter(|r| matches!(r.kind(), "list" | "tuple")).and_then(|r| {
                kids(r).into_iter().map(|k| match self.py_literal(k) {
                    Some(Sel::Key(name)) => Some(name),
                    _ => None,
                }).collect()
            });
            self.u.all_names = names;
        }
        if let Some(left) = child(n, "left") {
            // a bare annotation `x: T` declares, it does not assign
            self.py_target(left, Vec::new(), &Source::Value(ty, value), n.end_byte());
        }
        value
    }

    /// The class whose method (or a function inside it) has `name` as its instance or class parameter.
    fn py_self(&self, name: &str) -> Option<ClassId> {
        let mut scope = Some(self.scope);
        while let Some(s) = scope {
            let sc = &self.u.scopes[s as usize];
            if let ScopeKind::Func(f) = sc.kind {
                if let Some(binds) = sc.binds.get(name) {
                    let func = self.u.func(f);
                    let first = binds.len() == 1 && matches!(binds[0].kind, B::Param(_, 0, _));
                    return func.class.filter(|_| first && !func.is_static);
                }
            }
            scope = sc.parent;
        }
        None
    }

    /// `name` is the class parameter of a `@classmethod` around the place.
    fn py_class_receiver(&self, name: &str) -> bool {
        let mut scope = Some(self.scope);
        while let Some(s) = scope {
            let sc = &self.u.scopes[s as usize];
            if let ScopeKind::Func(f) = sc.kind {
                if sc.binds.contains_key(name) {
                    return self.u.func(f).is_class_method;
                }
            }
            scope = sc.parent;
        }
        false
    }

    fn py_target(&mut self, n: Node, path: Vec<Sel>, source: &Source, at: usize) {
        match n.kind() {
            "identifier" => {
                let name = self.text(n);
                let kind = Self::source_bind(source, path);
                self.py_bind(&name, kind, at);
            }
            "pattern_list" | "tuple_pattern" | "list_pattern" | "expression_list" | "tuple" | "list" => {
                let names = kids(n);
                let star = names.iter().position(|k| matches!(k.kind(), "list_splat_pattern" | "list_splat"));
                for (i, k) in names.iter().enumerate() {
                    let mut p = path.clone();
                    match star {
                        Some(s) if i > s => {
                            self.py_target(*k, Vec::new(), &Source::Opaque, at);
                            continue;
                        }
                        Some(s) if i == s => {
                            p.push(Sel::Rest);
                            if let Some(inner) = kids(*k).into_iter().next() {
                                self.py_target(inner, p, source, at);
                            }
                            continue;
                        }
                        _ => p.push(Sel::At(i)),
                    }
                    self.py_target(*k, p, source, at);
                }
            }
            "attribute" => {
                let written = self.py_quiet(n);
                if let Some((object, member)) = self.attribute(written) {
                    self.write(object, &member, Self::source_bind(source, path.clone()), at);
                }
                let Some(key) = self.py_key(n) else { return };
                if let Some((head, attr)) = key.split_once('.') {
                    if !attr.contains('.') {
                        if let Some(class) = self.py_self(head) {
                            // `cls.x = …` belongs to the class, `self.x = …` to the object
                            let is_static = self.py_class_receiver(head);
                            let field = match source {
                                Source::Value(ty, value) => Field { ty: *ty, value: *value, path, is_static, assigned: true, func: self.func, at: at as u32, block: self.block },
                                Source::Iter(value) | Source::With(value, _) => {
                                    // the element is not a plain value: kept as one through a synthetic name
                                    let name = format!("#{}:{attr}", n.start_byte());
                                    let scope = self.scope;
                                    let _ = value;
                                    self.bind_in(scope, &name, Self::source_bind(source, path), at, false);
                                    let value = self.put_at(at, E::Name(name));
                                    Field { ty: None, value: Some(value), path: Vec::new(), is_static, assigned: true, func: self.func, at: at as u32, block: self.block }
                                }
                                Source::Opaque | Source::Param(..) => Field { ty: None, value: Some(self.put(n, E::Unknown)), path, is_static, assigned: true, func: self.func, at: at as u32, block: self.block },
                            };
                            self.u.classes[class as usize].fields.entry(attr.to_owned()).or_default().push(field);
                        }
                    }
                }
            }
            "subscript" => {
                self.py_expr(n);
                let Some(object) = child(n, "value") else { return };
                if let Some(key) = self.py_key(object) {
                    let class = key.split_once('.').and_then(|(head, _)| self.py_self(head));
                    let index = child(n, "subscript").filter(|s| s.kind() != "slice");
                    let how = match (source, index) {
                        (Source::Value(_, Some(value)), Some(index)) if path.is_empty() => {
                            let k = self.py_expr(index);
                            Growth::Pair(k, *value)
                        }
                        (Source::Value(None, None), _) => return,
                        _ => Growth::Unknown,
                    };
                    self.grow(key, class, how);
                }
            }
            "parenthesized_expression" | "as_pattern_target" => {
                for k in kids(n) {
                    self.py_target(k, path.clone(), source, at);
                }
            }
            "list_splat_pattern" => {
                for k in kids(n) {
                    self.py_target(k, Vec::new(), &Source::Opaque, at);
                }
            }
            _ => {
                self.py_expr(n);
            }
        }
    }

    /// Binds a name in the scope Python gives it (`global`, `nonlocal`, the function around a comprehension).
    fn py_bind(&mut self, name: &str, kind: B, at: usize) {
        let scope = self.owner_scope();
        let declared = self.py_declared(scope, name);
        match declared {
            Some(target) => self.bind_in(target, name, kind, 0, true),
            None => self.bind_in(scope, name, kind, at, false),
        }
    }

    /// The scope of a name its function declares `global` or `nonlocal`.
    fn py_declared(&self, scope: ScopeId, name: &str) -> Option<ScopeId> {
        let global = self.u.scopes[scope as usize].binds.contains_key(&format!("#global:{name}"));
        if global {
            return Some(0);
        }
        if !self.u.scopes[scope as usize].binds.contains_key(&format!("#nonlocal:{name}")) {
            return None;
        }
        let mut up = self.u.scopes[scope as usize].parent;
        while let Some(s) = up {
            let sc = &self.u.scopes[s as usize];
            if matches!(sc.kind, ScopeKind::Func(_)) && sc.binds.contains_key(name) {
                return Some(s);
            }
            up = sc.parent;
        }
        None
    }

    fn py_parameters(&mut self, f: FuncId, scope: ScopeId, list: Option<Node>) {
        let mut keyword_only = false;
        for p in list.map(kids).unwrap_or_default() {
            let mut param = Param { name: String::new(), ty: None, default: None, star: Star::No, optional: false, keyword_only, doc: None };
            let mut name = child(p, "name");
            match p.kind() {
                "identifier" => name = Some(p),
                "typed_parameter" | "list_splat_pattern" | "dictionary_splat_pattern" | "default_parameter" | "typed_default_parameter" => {
                    let mut inner = p;
                    if p.kind() == "typed_parameter" {
                        inner = kids(p).into_iter().find(|k| k.kind() != "type").unwrap_or(p);
                    }
                    match inner.kind() {
                        "list_splat_pattern" => param.star = Star::Args,
                        "dictionary_splat_pattern" => param.star = Star::Kwargs,
                        _ => {}
                    }
                    if param.star != Star::No {
                        name = kids(inner).into_iter().next();
                        keyword_only = true;
                    } else if name.is_none() {
                        name = Some(inner);
                    }
                }
                "keyword_separator" => {
                    keyword_only = true;
                    continue;
                }
                "positional_separator" => continue,
                _ => {}
            }
            param.ty = child(p, "type").map(|t| self.py_type(t));
            param.default = child(p, "value").map(|v| self.py_expr(v));
            param.optional = param.default.is_some();
            let index = self.u.funcs[f as usize].params.len();
            match name {
                Some(n) if n.kind() == "identifier" => {
                    param.name = self.text(n);
                    let (at, name) = (0, param.name.clone());
                    self.bind_in(scope, &name, B::Param(f, index, Vec::new()), at, false);
                }
                other => {
                    // `def f((a, b))`: every name inside is a parameter of unknown type
                    let mut stack = vec![other.unwrap_or(p)];
                    while let Some(x) = stack.pop() {
                        if x.kind() == "identifier" {
                            let name = self.text(x);
                            self.bind_in(scope, &name, B::Opaque, 0, false);
                        }
                        stack.extend(kids(x));
                    }
                }
            }
            self.u.funcs[f as usize].params.push(param);
        }
    }

    fn py_function(&mut self, n: Node, decorators: &[Node]) {
        let Some(name_node) = child(n, "name") else { return };
        let name = self.text(name_node);
        let first = decorators.first().map_or(n, |d| *d).start_position().row + 1;
        let f = self.new_func(&name, FuncKind::Plain, (first, name_node.start_position().row + 1));
        let class = match self.u.scopes[self.scope as usize].kind {
            ScopeKind::Class(c) => Some(c),
            _ => None,
        };
        let mut setter = false;
        {
            let written: Vec<String> = decorators.iter().map(|d| self.text(*d).trim_start_matches('@').split('(').next().unwrap_or("").trim().to_owned()).collect();
            let func = &mut self.u.funcs[f as usize];
            func.class = class;
            func.is_async = has_token(n, "async");
            if class.is_some() {
                func.kind = FuncKind::Method;
            }
            if name == "__new__" {
                func.is_static = true;
            }
            if matches!(name.as_str(), "__init_subclass__" | "__class_getitem__") {
                func.is_class_method = true;
            }
            for d in written {
                match d.rsplit('.').next().unwrap_or("") {
                    "staticmethod" => func.is_static = true,
                    "classmethod" => func.is_class_method = true,
                    "property" | "cached_property" | "abstractproperty" => func.is_property = true,
                    "setter" | "deleter" => setter = true,
                    "overload" => func.kind = FuncKind::Signature,
                    "contextmanager" | "asynccontextmanager" => func.is_context = true,
                    "abstractmethod" | "override" | "final" | "lru_cache" | "cache" | "wraps" | "no_type_check" | "runtime_checkable" => {}
                    _ => func.replaced = true,
                }
            }
        }
        let outer = self.scope;
        let scope = self.new_scope(ScopeKind::Func(f));
        self.u.funcs[f as usize].scope = scope;
        let types = child(n, "type_parameters").map(kids).unwrap_or_default();
        for t in types {
            let (name, bound) = self.py_type_parameter(t);
            self.u.funcs[f as usize].tparams.push(name.clone());
            self.bind_in(scope, &name, B::TypeParam(bound, None), 0, false);
        }
        self.py_parameters(f, scope, child(n, "parameters"));
        let ret = child(n, "return_type").map(|t| self.py_type(t));
        self.u.funcs[f as usize].ret = ret;
        if let Some(body) = child(n, "body") {
            self.u.funcs[f as usize].stub = kids(body).into_iter().all(|s| match s.kind() {
                "pass_statement" | "raise_statement" => true,
                "expression_statement" => kids(s).first().is_some_and(|e| matches!(e.kind(), "string" | "ellipsis" | "concatenated_string")),
                _ => false,
            });
            let before = self.func.replace(f);
            self.in_scope(scope, |l| {
                l.py_declarations(body, scope);
                l.region(n.start_byte(), BlockKind::Func, Role::Frame, |l| {
                    // the parameters belong to the body
                    let block = l.block;
                    for binds in l.u.scopes[scope as usize].binds.values_mut() {
                        for b in binds.iter_mut() {
                            b.block = block;
                        }
                    }
                    l.py_block(body)
                });
            });
            self.func = before;
        }
        if setter {
            return;
        }
        if let Some(c) = class {
            self.u.classes[c as usize].methods.entry(name.clone()).or_default().push(f);
        }
        let _ = outer;
        self.py_bind(&name, B::Func(f), n.end_byte());
    }

    /// The `global`/`nonlocal` names of a body, before its assignments are bound.
    fn py_declarations(&mut self, n: Node, scope: ScopeId) {
        for k in kids(n) {
            match k.kind() {
                "global_statement" | "nonlocal_statement" => {
                    let kind = if k.kind() == "global_statement" { "global" } else { "nonlocal" };
                    for name in kids(k).into_iter().filter(|c| c.kind() == "identifier") {
                        let name = format!("#{kind}:{}", self.text(name));
                        self.bind_in(scope, &name, B::Opaque, 0, false);
                    }
                }
                "function_definition" | "class_definition" | "decorated_definition" | "expression_statement" => {}
                _ => self.py_declarations(k, scope),
            }
        }
    }

    fn py_type_parameter(&mut self, t: Node) -> (String, Option<TypeId>) {
        // `T`, `T: Bound`
        let inner = if t.kind() == "type" { kids(t).into_iter().next().unwrap_or(t) } else { t };
        if inner.kind() == "constrained_type" {
            let parts = kids(inner);
            if let [name, bound] = parts[..] {
                let bound = self.py_type(bound);
                return (self.text(name), Some(bound));
            }
        }
        (self.text(inner), None)
    }

    fn py_class(&mut self, n: Node, decorators: &[Node]) {
        let Some(name_node) = child(n, "name") else { return };
        let name = self.text(name_node);
        let first = decorators.first().map_or(n, |d| *d).start_position().row + 1;
        let class = self.u.classes.len() as ClassId;
        let scope = self.new_scope(ScopeKind::Class(class));
        self.u.classes.push(Class {
            name: name.clone(),
            lines: (first as u32, name_node.start_position().row as u32 + 1),
            scope,
            interface: false,
            tparams: Vec::new(),
            bases: Vec::new(),
            base_types: Vec::new(),
            open_bases: false,
            methods: HashMap::new(),
            fields: HashMap::new(),
            maker: None,
        });
        for t in child(n, "type_parameters").map(kids).unwrap_or_default() {
            let (name, bound) = self.py_type_parameter(t);
            self.u.classes[class as usize].tparams.push(name.clone());
            self.bind_in(scope, &name, B::TypeParam(bound, None), 0, false);
        }
        for base in child(n, "superclasses").map(kids).unwrap_or_default() {
            match base.kind() {
                "identifier" | "attribute" => {
                    let e = self.py_expr(base);
                    self.u.classes[class as usize].bases.push((e, Vec::new()));
                }
                "subscript" => {
                    let e = child(base, "value").map(|v| self.py_expr(v)).unwrap_or_else(|| self.put(base, E::Unknown));
                    let args = self.py_subscript_types(base);
                    self.u.classes[class as usize].bases.push((e, args));
                }
                "keyword_argument" => {
                    let value = child(base, "value").map(|v| self.text(v)).unwrap_or_default();
                    if child(base, "name").is_some_and(|k| self.text(k) == "metaclass") && !matches!(value.rsplit('.').next(), Some("ABCMeta" | "EnumMeta" | "EnumType")) {
                        self.u.classes[class as usize].open_bases = true;
                    }
                }
                _ => {
                    self.py_expr(base);
                    self.u.classes[class as usize].open_bases = true;
                }
            }
        }
        if let Some(body) = child(n, "body") {
            let before = self.func.take();
            self.in_scope(scope, |l| l.region(body.start_byte(), BlockKind::Plain, Role::Once, |l| l.py_block(body)));
            self.func = before;
        }
        let declared: Vec<(String, Field)> = self.u.scopes[scope as usize].binds.iter()
            .flat_map(|(name, binds)| binds.iter().filter_map(|b| match &b.kind {
                B::Value { ty, value, path } => Some((name.clone(), Field { ty: *ty, value: *value, path: path.clone(), is_static: true, assigned: false, func: None, at: 0, block: 0 })),
                _ => None,
            })).collect();
        for (name, field) in declared {
            self.u.classes[class as usize].fields.entry(name).or_default().push(field);
        }
        self.py_bind(&name, B::Class(class), n.end_byte());
    }

    /// The type parameters of the classes written with `Generic[T]`/`Protocol[T]` or a base with type variables.
    fn py_class_parameters(&mut self) {
        let variable = |u: &Unit, name: &str| -> bool {
            u.scopes[0].binds.get(name).is_some_and(|b| b.iter().any(|b| match &b.kind {
                B::Value { value: Some(v), .. } => match &u.expr(*v).kind {
                    E::Call { callee, .. } => match &u.expr(*callee).kind {
                        E::Name(n) => n == "TypeVar",
                        E::Attr(_, n) => n == "TypeVar",
                        _ => false,
                    },
                    _ => false,
                },
                B::Import { name: Some(n), .. } => n.len() <= 2 || n.ends_with("_T") || n.ends_with("_co"),
                _ => false,
            }))
        };
        for c in 0..self.u.classes.len() {
            if !self.u.classes[c].tparams.is_empty() {
                continue;
            }
            let mut explicit: Option<Vec<String>> = None;
            let mut seen: Vec<String> = Vec::new();
            for (base, args) in &self.u.classes[c].bases {
                let generic = match &self.u.expr(*base).kind {
                    E::Name(n) | E::Attr(_, n) => matches!(n.as_str(), "Generic" | "Protocol"),
                    _ => false,
                };
                let mut names = Vec::new();
                let mut stack: Vec<TypeId> = args.iter().rev().copied().collect();
                while let Some(t) = stack.pop() {
                    match &self.u.types[t as usize] {
                        T::Name { path, args, .. } => {
                            if let [name] = &path[..] {
                                if variable(&self.u, name) && !names.contains(name) {
                                    names.push(name.clone());
                                }
                            }
                            stack.extend(args.iter().rev());
                        }
                        T::List(t) => stack.push(*t),
                        T::Tuple(ts) | T::Union(ts) => stack.extend(ts.iter().rev()),
                        _ => {}
                    }
                }
                if generic && !names.is_empty() {
                    explicit = Some(names);
                } else {
                    for n in names {
                        if !seen.contains(&n) {
                            seen.push(n);
                        }
                    }
                }
            }
            self.u.classes[c].tparams = explicit.unwrap_or(seen);
        }
    }

    /// `x`, `self.x`, `a.b.c` over names.
    fn py_key(&self, n: Node) -> Option<String> {
        match n.kind() {
            "identifier" => Some(self.text(n)),
            "attribute" => Some(format!("{}.{}", self.py_key(child(n, "object")?)?, self.text(child(n, "attribute")?))),
            "parenthesized_expression" => self.py_key(kids(n).into_iter().next()?),
            "named_expression" => Some(self.text(child(n, "name")?)),
            _ => None,
        }
    }

    /// What holds where the condition is true, or false.
    fn py_tests(&mut self, n: Node, positive: bool) -> Tests {
        match n.kind() {
            "parenthesized_expression" => kids(n).into_iter().next().map(|k| self.py_tests(k, positive)).unwrap_or_default(),
            "not_operator" => child(n, "argument").map(|k| self.py_tests(k, !positive)).unwrap_or_default(),
            "boolean_operator" => {
                let (Some(left), Some(right)) = (child(n, "left"), child(n, "right")) else { return Vec::new() };
                let (mut a, b) = (self.py_tests(left, positive), self.py_tests(right, positive));
                if has_token(n, "and") != positive {
                    return either(a, b);
                }
                a.extend(b);
                a
            }
            "call" => {
                let Some(function) = child(n, "function").filter(|f| self.py_key(*f).is_some()) else { return Vec::new() };
                let name = self.text(function);
                let args = child(n, "arguments").map(kids).unwrap_or_default();
                if name == "isinstance" {
                    let [value, class] = args[..] else { return Vec::new() };
                    let Some(key) = self.py_key(value) else { return Vec::new() };
                    return vec![(key, match self.py_classes(class) {
                        Some(classes) => Check::Is(classes.into_iter().map(|c| self.py_quiet(c)).collect(), positive),
                        None => Check::Unread,
                    })];
                }
                let places: Vec<(String, usize)> = args.iter().enumerate().filter_map(|(i, a)| Some((self.py_key(*a)?, i))).collect();
                if matches!(name.as_str(), "hasattr" | "callable" | "issubclass" | "getattr") {
                    return places.into_iter().take(1).map(|(key, _)| (key, Check::Unread)).collect();
                }
                if places.is_empty() {
                    return Vec::new();
                }
                let callee = self.py_quiet(function);
                places.into_iter().map(|(key, i)| (key, Check::Guard(callee, Some(i), positive))).collect()
            }
            "comparison_operator" => self.py_comparison(n, positive),
            // an attribute that is there, or true
            "attribute" => child(n, "object").and_then(|o| self.py_key(o)).map(|key| (key, Check::Unread)).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    /// `type(x) is C`, `x.kind == "a"`, `x in xs`
    fn py_comparison(&mut self, n: Node, positive: bool) -> Tests {
        let parts = kids(n);
        let [left, right] = parts[..] else { return Vec::new() };
        let not = has_token(n, "!=") || has_token(n, "is not");
        let equal = not || has_token(n, "is") || has_token(n, "==");
        let holds = positive != not;
        if left.kind() == "call" && child(left, "function").is_some_and(|f| self.text(f) == "type") {
            let args = child(left, "arguments").map(kids).unwrap_or_default();
            let Some(key) = args.first().and_then(|a| self.py_key(*a)) else { return Vec::new() };
            return match self.py_classes(right).filter(|_| equal && holds) {
                Some(classes) => vec![(key, Check::Is(classes.into_iter().map(|c| self.py_quiet(c)).collect(), true))],
                // an object of a subclass is not told apart
                None => vec![(key, Check::Unread)],
            };
        }
        let object = |l: &Self, n: Node| (n.kind() == "attribute").then(|| Some((l.py_key(child(n, "object")?)?, l.text(child(n, "attribute")?)))).flatten();
        for (value, constant) in [(left, right), (right, left)] {
            if constant.kind() == "none" {
                return object(self, value).map(|(key, _)| (key, Check::Unread)).into_iter().collect();
            }
            if let (true, Some((key, member))) = (equal, object(self, value)) {
                let written = match self.py_literal(constant) {
                    Some(Sel::Key(text)) => Some(text),
                    _ => self.py_key(constant).filter(|k| k.contains('.') && k.starts_with(char::is_uppercase)),
                };
                if let Some(written) = written {
                    return vec![(key, Check::Field(member, written, holds))];
                }
            }
        }
        parts.iter().flat_map(|n| self.py_key(*n).into_iter().chain(object(self, *n).map(|o| o.0))).map(|key| (key, Check::Unread)).collect()
    }

    fn py_classes<'t>(&self, n: Node<'t>) -> Option<Vec<Node<'t>>> {
        match n.kind() {
            "identifier" | "attribute" => Some(vec![n]),
            "tuple" | "parenthesized_expression" => {
                let all: Option<Vec<Vec<Node>>> = kids(n).into_iter().map(|k| self.py_classes(k)).collect();
                all.map(|v| v.into_iter().flatten().collect()).filter(|v: &Vec<Node>| !v.is_empty())
            }
            "binary_operator" if has_token(n, "|") => {
                let mut left = self.py_classes(child(n, "left")?)?;
                left.extend(self.py_classes(child(n, "right")?)?);
                Some(left)
            }
            _ => None,
        }
    }

    pub(super) fn py_expr(&mut self, n: Node) -> ExprId {
        if self.depth > MAX_DEPTH {
            return self.put(n, E::Unknown);
        }
        self.depth += 1;
        let out = self.py_expr_inner(n);
        self.depth -= 1;
        out
    }

    /// An expression that is not used as a value there (called, written, tested, decorated with).
    fn py_quiet(&mut self, n: Node) -> ExprId {
        self.quiet = true;
        self.py_expr(n)
    }

    fn py_expr_inner(&mut self, n: Node) -> ExprId {
        let quiet = std::mem::take(&mut self.quiet);
        match n.kind() {
            "identifier" => {
                let name = self.text(n);
                self.put_value(n, E::Name(name), quiet)
            }
            "dotted_name" => {
                let mut value = None;
                for k in kids(n) {
                    let name = self.text(k);
                    value = Some(match value {
                        None => self.put(k, E::Name(name)),
                        Some(object) => self.put(k, E::Attr(object, name)),
                    });
                }
                value.unwrap_or_else(|| self.put(n, E::Unknown))
            }
            "none" => self.put(n, E::Null),
            "integer" | "float" | "true" | "false" | "ellipsis" => self.put(n, E::Prim),
            "string" | "concatenated_string" | "comparison_operator" | "not_operator" => {
                self.py_inner_exprs(n);
                let kind = match self.py_literal(n) {
                    Some(Sel::Key(text)) => E::Text(text),
                    _ => E::Prim,
                };
                self.put(n, kind)
            }
            "attribute" => {
                let (Some(object), Some(name)) = (child(n, "object"), child(n, "attribute")) else { return self.put(n, E::Unknown) };
                let name = self.text(name);
                self.quiet = name == "__call__";
                let object = self.py_expr(object);
                self.put_value(n, E::Attr(object, name), quiet)
            }
            "call" => self.py_call(n),
            "subscript" => {
                let Some(value) = child(n, "value") else { return self.put(n, E::Unknown) };
                let value = self.py_expr(value);
                let mut c = n.walk();
                let subs: Vec<Node> = n.children_by_field_name("subscript", &mut c).collect();
                for s in &subs {
                    self.py_expr(*s);
                }
                let kind = match &subs[..] {
                    [one] if one.kind() == "slice" => E::Slice(value),
                    [one] => E::Index(value, self.py_literal(*one)),
                    _ => E::Unknown,
                };
                self.put(n, kind)
            }
            "slice" => {
                self.py_block_exprs(n);
                self.put(n, E::Prim)
            }
            "list" | "set" => {
                let items = kids(n).into_iter().map(|k| self.py_expr(k)).collect();
                self.put(n, E::List(items))
            }
            "tuple" | "expression_list" => {
                let items = kids(n).into_iter().map(|k| self.py_expr(k)).collect();
                self.put(n, E::Tuple(items))
            }
            "dictionary" => {
                let mut pairs = Vec::new();
                let mut open = false;
                for k in kids(n) {
                    match (k.kind(), child(k, "key"), child(k, "value")) {
                        ("pair", Some(a), Some(b)) => pairs.push((self.py_expr(a), self.py_expr(b))),
                        _ => {
                            open = true;
                            self.py_block_exprs(k);
                        }
                    }
                }
                self.put(n, if open { E::Unknown } else { E::Dict(pairs) })
            }
            "list_splat" | "dictionary_splat" => {
                let inner = kids(n).first().map(|k| self.py_expr(*k)).unwrap_or_else(|| self.put(n, E::Unknown));
                self.put(n, if n.kind() == "list_splat" { E::Spread(inner) } else { E::Unknown })
            }
            "parenthesized_expression" => {
                self.quiet = quiet;
                let inner = kids(n).first().map(|k| self.py_expr(*k)).unwrap_or_else(|| self.put(n, E::Unknown));
                self.put(n, E::Same(inner))
            }
            "named_expression" => {
                let value = child(n, "value").map(|v| self.py_expr(v));
                if let Some(name) = child(n, "name") {
                    let name = self.text(name);
                    self.py_bind(&name, B::Value { ty: None, value, path: Vec::new() }, n.end_byte());
                }
                let value = value.unwrap_or_else(|| self.put(n, E::Unknown));
                self.put(n, E::Same(value))
            }
            "conditional_expression" => {
                let parts = kids(n);
                let [a, cond, b] = parts[..] else { return self.put(n, E::Unknown) };
                self.py_expr(cond);
                let (yes, no) = (self.py_tests(cond, true), self.py_tests(cond, false));
                self.add_facts(&yes, a.start_byte(), a.end_byte());
                self.add_facts(&no, b.start_byte(), b.end_byte());
                // the condition runs first
                let (at, group) = (cond.end_byte(), self.group(Group::Choice { exhaustive: true }));
                let a = self.region(at, BlockKind::Cond, Role::In(group, Part::Arm), |l| l.py_expr(a));
                let b = self.region(at, BlockKind::Cond, Role::In(group, Part::Arm), |l| l.py_expr(b));
                self.put(n, E::Alt(vec![a, b]))
            }
            "boolean_operator" => {
                let (Some(left), Some(right)) = (child(n, "left"), child(n, "right")) else { return self.put(n, E::Unknown) };
                let and = has_token(n, "and");
                let l = self.py_expr(left);
                let tests = self.py_tests(left, and);
                self.add_facts(&tests, right.start_byte(), right.end_byte());
                // under `and` the right side ran wherever the whole is true
                let r = if and { self.py_expr(right) } else { self.region(right.start_byte(), BlockKind::Plain, Role::Maybe, |x| x.py_expr(right)) };
                self.put(n, if and { E::And(l, r) } else { E::Alt(vec![l, r]) })
            }
            "binary_operator" => {
                let (Some(left), Some(right)) = (child(n, "left"), child(n, "right")) else { return self.put(n, E::Unknown) };
                let op = child(n, "operator").map(|o| self.text(o)).unwrap_or_default();
                let (l, r) = (self.py_expr(left), self.py_expr(right));
                self.put(n, dunder(&op).map_or(E::Unknown, |m| E::Binary(m, l, r)))
            }
            "await" => {
                let inner = kids(n).first().map(|k| self.py_expr(*k)).unwrap_or_else(|| self.put(n, E::Unknown));
                self.put(n, E::Await(inner))
            }
            "yield" => {
                let value = kids(n).first().map(|k| self.py_expr(*k)).unwrap_or_else(|| self.put(n, E::Null));
                let value = if has_token(n, "from") { self.put(n, E::Spread(value)) } else { value };
                if let Some(f) = self.func {
                    let func = &mut self.u.funcs[f as usize];
                    func.is_generator = true;
                    func.yields.push(value);
                    func.swallows |= caught(n);
                }
                self.put(n, E::Yield)
            }
            "lambda" => {
                let f = self.new_func("", FuncKind::Value, (0, 0));
                let scope = self.new_scope(ScopeKind::Func(f));
                self.u.funcs[f as usize].scope = scope;
                let before = self.func.replace(f);
                self.region(n.start_byte(), BlockKind::Func, Role::Frame, |l| {
                    l.in_outer_defaults(f, scope, child(n, "parameters"));
                    l.in_scope(scope, |l| {
                        if let Some(body) = child(n, "body") {
                            let value = l.py_expr(body);
                            l.u.funcs[f as usize].returns.push(value);
                        }
                    });
                });
                self.func = before;
                self.put(n, E::Func(f))
            }
            "list_comprehension" | "set_comprehension" | "generator_expression" | "dictionary_comprehension" => self.py_comprehension(n),
            "assignment" => self.py_assignment(n).unwrap_or_else(|| self.put(n, E::Unknown)),
            "augmented_assignment" => {
                self.py_stmt(n);
                self.put(n, E::Unknown)
            }
            "as_pattern" => {
                // outside `with`/`except`/`case` the grammar gives this only to broken code
                self.py_block_exprs(n);
                self.put(n, E::Unknown)
            }
            "keyword_argument" => child(n, "value").map(|v| self.py_expr(v)).unwrap_or_else(|| self.put(n, E::Unknown)),
            "type" | "comment" => self.put(n, E::Unknown),
            _ => {
                self.py_block_exprs(n);
                self.put(n, E::Unknown)
            }
        }
    }

    fn in_outer_defaults(&mut self, f: FuncId, scope: ScopeId, list: Option<Node>) {
        self.py_parameters(f, scope, list);
    }

    /// The expressions inside an f-string, a comparison, a `not`.
    fn py_inner_exprs(&mut self, n: Node) {
        for k in kids(n) {
            match k.kind() {
                "string_start" | "string_content" | "string_end" | "escape_sequence" => {}
                "string" | "interpolation" | "format_specifier" | "concatenated_string" => self.py_inner_exprs(k),
                "type_conversion" => {}
                _ => {
                    self.py_expr(k);
                }
            }
        }
    }

    fn py_literal(&self, n: Node) -> Option<Sel> {
        match n.kind() {
            "integer" => self.text(n).parse().ok().map(Sel::At),
            "string" => {
                let content: Vec<Node> = kids(n).into_iter().filter(|k| k.kind() == "string_content").collect();
                match content[..] {
                    [one] if kids(n).iter().all(|k| k.kind() != "interpolation") => Some(Sel::Key(self.text(one))),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn py_comprehension(&mut self, n: Node) -> ExprId {
        let clauses: Vec<Node> = kids(n).into_iter().filter(|k| matches!(k.kind(), "for_in_clause" | "if_clause")).collect();
        let body = child(n, "body");
        let scope = self.new_scope(ScopeKind::Comp);
        let mut first = true;
        // a comprehension runs its element once per item
        let (key, value) = self.region(n.start_byte(), BlockKind::Loop, Role::Loop(Round::While), |l| {
            for clause in &clauses {
                if clause.kind() == "for_in_clause" {
                    let (Some(left), Some(right)) = (child(*clause, "left"), child(*clause, "right")) else { continue };
                    let value = if first { l.py_expr(right) } else { l.in_scope(scope, |l| l.py_expr(right)) };
                    first = false;
                    l.in_scope(scope, |l| l.py_comp_target(left, Vec::new(), &Source::Iter(value), scope, n.start_byte()));
                } else {
                    let Some(cond) = kids(*clause).into_iter().next() else { continue };
                    l.in_scope(scope, |l| {
                        l.py_expr(cond);
                        let tests = l.py_tests(cond, true);
                        if let Some(b) = body {
                            l.add_facts(&tests, b.start_byte(), b.end_byte());
                        }
                        l.add_facts(&tests, clause.end_byte(), n.end_byte());
                    });
                }
            }
            // written first, run after the clauses
            l.in_scope(scope, |l| l.region(n.end_byte(), BlockKind::Plain, Role::Once, |l| match body {
                Some(b) if b.kind() == "pair" => {
                    let k = child(b, "key").map(|k| l.py_expr(k));
                    let v = child(b, "value").map(|v| l.py_expr(v));
                    (k, v)
                }
                Some(b) => (None, Some(l.py_expr(b))),
                None => (None, None),
            }))
        });
        let value = value.unwrap_or_else(|| self.put(n, E::Unknown));
        let lazy = n.kind() == "generator_expression";
        self.put(n, E::Comp { key, value, lazy })
    }

    fn py_comp_target(&mut self, n: Node, path: Vec<Sel>, source: &Source, scope: ScopeId, at: usize) {
        match n.kind() {
            "identifier" => {
                let name = self.text(n);
                self.bind_in(scope, &name, Self::source_bind(source, path), at, false);
            }
            "pattern_list" | "tuple_pattern" | "list_pattern" => {
                let names = kids(n);
                let star = names.iter().position(|k| k.kind() == "list_splat_pattern");
                for (i, k) in names.iter().enumerate() {
                    let mut p = path.clone();
                    p.push(Sel::At(i));
                    let source = if star.is_some_and(|s| i >= s) { &Source::Opaque } else { source };
                    self.py_comp_target(*k, p, source, scope, at);
                }
            }
            _ => {
                for k in kids(n) {
                    self.py_comp_target(k, Vec::new(), &Source::Opaque, scope, at);
                }
            }
        }
    }

    fn py_call(&mut self, n: Node) -> ExprId {
        let function = child(n, "function");
        let callee = function.map(|f| self.py_quiet(f)).unwrap_or_else(|| self.put(n, E::Unknown));
        let mut args = Vec::new();
        let mut targs = Vec::new();
        let leaf = match &self.u.expr(callee).kind {
            E::Name(name) | E::Attr(_, name) => name.clone(),
            _ => String::new(),
        };
        if let Some(list) = child(n, "arguments") {
            if list.kind() == "generator_expression" {
                let value = self.py_expr(list);
                args.push(Arg { value, keyword: None, spread: false });
            } else {
                for (i, a) in kids(list).into_iter().enumerate() {
                    let keyword = (a.kind() == "keyword_argument").then(|| child(a, "name").map(|k| self.text(k))).flatten();
                    let spread = matches!(a.kind(), "list_splat" | "dictionary_splat");
                    // `cast(T, x)`, `TypeVar("T", bound=T)`: the argument is a written type
                    let typed = leaf == "cast" && i == 0 || leaf == "TypeVar" && (keyword.as_deref() == Some("bound") || i > 0 && keyword.is_none());
                    if typed {
                        let node = child(a, "value").unwrap_or(a);
                        let ty = self.py_type(node);
                        targs.push(ty);
                    }
                    let value = self.py_expr(a);
                    args.push(Arg { value, keyword, spread });
                }
            }
        }
        if let Some(f) = function.filter(|f| f.kind() == "attribute") {
            if let (Some(key), Some(how)) = (child(f, "object").and_then(|o| self.py_key(o)), Self::growth(&leaf, &args)) {
                let class = key.split_once('.').and_then(|(head, _)| self.py_self(head));
                self.grow(key, class, how);
            }
        }
        // `x.__dict__.update(…)`
        if leaf == "update" {
            if let Some((dict, _)) = self.attribute(callee) {
                if let Some((object, _)) = self.attribute(dict).filter(|(_, name)| name == "__dict__") {
                    self.write(object, ANY_MEMBER, B::Opaque, n.end_byte());
                }
            }
        }
        // `setattr(x, "m", v)`
        if let ("setattr" | "delattr", Some(list)) = (leaf.as_str(), child(n, "arguments")) {
            let nodes = kids(list);
            if let (Some(object), Some(name)) = (args.first(), nodes.get(1)) {
                let member = match self.py_literal(*name) {
                    Some(Sel::Key(name)) => name,
                    _ => ANY_MEMBER.to_owned(),
                };
                let kind = args.get(2).map_or(B::Opaque, |v| B::Value { ty: None, value: Some(v.value), path: Vec::new() });
                self.write(object.value, &member, kind, n.end_byte());
            }
        }
        let call = self.put(n, E::Call { callee, args: args.clone(), targs });
        self.link_arguments(call, &args);
        self.site(n, call);
        call
    }

    fn py_subscript_types(&mut self, n: Node) -> Vec<TypeId> {
        let mut c = n.walk();
        let subs: Vec<Node> = n.children_by_field_name("subscript", &mut c).collect();
        subs.into_iter().flat_map(|s| if s.kind() == "tuple" { kids(s) } else { vec![s] }).map(|s| self.py_type(s)).collect()
    }

    /// A written type; names are read as at the end of the module (annotations may refer to later definitions).
    fn py_type(&mut self, n: Node) -> TypeId {
        if self.depth > MAX_DEPTH {
            return self.put_type(T::Unknown);
        }
        self.depth += 1;
        let out = self.py_type_inner(n);
        self.depth -= 1;
        out
    }

    fn py_type_inner(&mut self, n: Node) -> TypeId {
        let name = |l: &mut Self, path: String, args: Vec<TypeId>| {
            let scope = l.scope;
            let path = path.split('.').map(|s| s.trim().to_owned()).collect();
            l.put_type(T::Name { path, args, scope })
        };
        match n.kind() {
            "type" | "parenthesized_expression" => match kids(n).first() {
                Some(k) => self.py_type(*k),
                None => self.put_type(T::Unknown),
            },
            "identifier" => {
                let text = self.text(n);
                name(self, text, Vec::new())
            }
            "attribute" => match self.py_key(n) {
                Some(key) => name(self, key, Vec::new()),
                None => self.put_type(T::Unknown),
            },
            "member_type" => {
                let text = self.text(n);
                name(self, text, Vec::new())
            }
            "none" => self.put_type(T::Null),
            "subscript" => {
                let Some(key) = child(n, "value").and_then(|v| self.py_key(v)) else { return self.put_type(T::Unknown) };
                let args = self.py_subscript_types(n);
                name(self, key, args)
            }
            "generic_type" => {
                let parts = kids(n);
                let Some(head) = parts.first().map(|h| self.text(*h)) else { return self.put_type(T::Unknown) };
                let args = parts[1..].iter().flat_map(|p| kids(*p)).map(|a| self.py_type(a)).collect();
                name(self, head, args)
            }
            "binary_operator" if has_token(n, "|") => {
                let parts: Vec<TypeId> = [child(n, "left"), child(n, "right")].into_iter().flatten().map(|p| self.py_type(p)).collect();
                self.put_type(T::Union(parts))
            }
            "union_type" => {
                let parts = kids(n).into_iter().map(|p| self.py_type(p)).collect();
                self.put_type(T::Union(parts))
            }
            "list" | "tuple" => {
                let parts = kids(n).into_iter().map(|p| self.py_type(p)).collect();
                self.put_type(T::Tuple(parts))
            }
            "string" => {
                let content: Vec<Node> = kids(n).into_iter().filter(|k| k.kind() == "string_content").collect();
                let [one] = content[..] else { return self.put_type(T::Unknown) };
                let written = self.text(one);
                let mut parser = Parser::new();
                if parser.set_language(&codegraph_python::tree_sitter_language()).is_err() {
                    return self.put_type(T::Unknown);
                }
                let bytes = written.trim().as_bytes().to_vec();
                let Some(tree) = parser.parse(&bytes, None) else { return self.put_type(T::Unknown) };
                let before = std::mem::replace(&mut self.src, std::rc::Rc::new(bytes));
                let statement = kids(tree.root_node());
                let out = match statement[..] {
                    [s] if s.kind() == "expression_statement" && !tree.root_node().has_error() => match kids(s)[..] {
                        [e] => self.py_type(e),
                        _ => self.put_type(T::Unknown),
                    },
                    _ => self.put_type(T::Unknown),
                };
                self.src = before;
                out
            }
            "integer" | "float" | "true" | "false" => self.put_type(T::Prim),
            _ => self.put_type(T::Unknown),
        }
    }
}

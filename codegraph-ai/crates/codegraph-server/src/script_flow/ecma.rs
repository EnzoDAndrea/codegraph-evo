// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! TypeScript and JavaScript lowered to [`super::ir`].
use super::flow::{Group, Jump, Part, Role, Round};
use super::ir::*;
use super::lower::*;
use codegraph_parser_api::tree_sitter::{Node, Parser};
use std::collections::HashMap;

const MAX_DEPTH: usize = 300;
/// The name the call signature of a type is kept under.
pub(super) const CALLED: &str = "()";

pub(super) fn lower(path: &str, src: Vec<u8>) -> Option<Unit> {
    let extension = path.rsplit('.').next()?;
    let lang = match extension {
        "ts" | "tsx" | "mts" | "cts" => Lang::TypeScript,
        "js" | "jsx" | "mjs" | "cjs" => Lang::JavaScript,
        _ => return None,
    };
    let mut parser = Parser::new();
    parser.set_language(&codegraph_typescript::tree_sitter_language(path)).ok()?;
    let tree = parser.parse(&src, None).filter(|t| src.len() < 1 << 16 || crate::watcher::type_flow::readable(t))?;
    let root = tree.root_node();
    let mut l = Lower::new(path, lang, src);
    l.u.is_module = kids(root).iter().any(|k| matches!(k.kind(), "import_statement" | "export_statement"));
    // a function declared in a block is visible around it only outside strict mode
    l.strict = lang != Lang::JavaScript || l.u.is_module || path.ends_with(".mjs") || l.ts_directive(root);
    if lang == Lang::JavaScript {
        l.ts_constructors(root);
    }
    l.ts_block(root);
    for (scope, block, name, kind, at) in std::mem::take(&mut l.pending) {
        l.assign(scope, block, &name, kind, at);
    }
    l.ts_hoist();
    l.u.order = super::flow::Order::of(&l.u.blocks, &l.u.jumps);
    if !l.u.is_module && (l.u.whole_export.is_some() || !l.u.exports.is_empty() || l.u.commonjs || l.u.exprs.iter().any(|e| matches!(e.kind, E::Module(_)))) {
        l.u.is_module = true;
    }
    Some(l.u)
}

fn leaves(n: Node) -> bool {
    match n.kind() {
        "return_statement" | "throw_statement" | "continue_statement" | "break_statement" => true,
        "statement_block" => kids(n).into_iter().any(leaves),
        "else_clause" => kids(n).into_iter().next().is_some_and(leaves),
        "if_statement" => child(n, "consequence").is_some_and(leaves) && child(n, "alternative").is_some_and(leaves),
        _ => false,
    }
}

fn unquote(text: &str) -> &str {
    text.trim_matches(['\'', '"', '`'])
}

impl Lower {
    fn assign(&mut self, from: ScopeId, block: BlockId, name: &str, kind: B, at: u32) {
        let mut scope = Some(from);
        while let Some(s) = scope {
            let sc = &self.u.scopes[s as usize];
            if let Some(first) = sc.binds.get(name).and_then(|b| b.first()) {
                let foreign = self.u.frame(first.block) != self.u.frame(block);
                let bind = Bind { kind, at, block: if foreign { first.block } else { block }, foreign };
                self.u.scopes[s as usize].binds.get_mut(name).unwrap().push(bind);
                self.u.assignments.entry((s, name.to_owned())).or_default().push((at, from));
                return;
            }
            scope = sc.parent;
        }
    }

    fn ts_block(&mut self, n: Node) {
        for k in kids(n) {
            self.ts_stmt(k);
        }
    }

    /// `"use strict"` among the first statements.
    fn ts_directive(&self, body: Node) -> bool {
        kids(body).into_iter().filter(|k| k.kind() != "comment").take_while(|k| k.kind() == "expression_statement" && kids(*k).first().is_some_and(|e| e.kind() == "string"))
            .any(|k| kids(k).first().is_some_and(|e| unquote(&self.text(*e)) == "use strict"))
    }

    /// Gives the functions declared in blocks to the function around, unless a name in between is not a plain variable.
    fn ts_hoist(&mut self) {
        for (from, block, name, f, at) in std::mem::take(&mut self.hoisted) {
            let mut scope = self.u.scopes[from as usize].parent;
            while let Some(s) = scope {
                let sc = &self.u.scopes[s as usize];
                let owner = !matches!(sc.kind, ScopeKind::Block);
                let taken = sc.binds.get(&name).is_some_and(|all| !owner || all.iter().any(|b| !matches!(b.kind, B::Func(_) | B::Value { .. } | B::Opaque)));
                if taken {
                    break;
                }
                if owner {
                    let bind = Bind { kind: B::Func(f), at, block, foreign: false };
                    self.u.scopes[s as usize].binds.entry(name).or_default().push(bind);
                    break;
                }
                scope = sc.parent;
            }
        }
    }

    /// A block with its own scope.
    fn ts_scoped(&mut self, n: Node, kind: BlockKind, role: Role) {
        let scope = self.new_scope(ScopeKind::Block);
        self.in_scope(scope, |l| l.region(n.start_byte(), kind, role, |l| if n.kind() == "statement_block" { l.ts_block(n) } else { l.ts_stmt(n) }));
    }

    fn ts_stmt(&mut self, n: Node) {
        if self.depth > MAX_DEPTH {
            return;
        }
        self.depth += 1;
        self.ts_stmt_inner(n);
        self.depth -= 1;
    }

    fn ts_stmt_inner(&mut self, n: Node) {
        match n.kind() {
            "program" => self.ts_block(n),
            "statement_block" => self.ts_scoped(n, BlockKind::Plain, Role::Once),
            "expression_statement" => {
                for k in kids(n) {
                    if matches!(k.kind(), "internal_module") {
                        self.ts_namespace(k);
                    } else {
                        self.ts_expr(k);
                        // `assert(x instanceof C)`, `assertC(x)`: what follows runs only when it holds
                        let name = child(k, "function").filter(|_| k.kind() == "call_expression").and_then(|f| self.ts_key(f)).unwrap_or_default();
                        let condition = child(k, "arguments").and_then(|a| kids(a).into_iter().next());
                        let tests = match condition {
                            Some(c) if matches!(name.as_str(), "assert" | "assert.ok" | "invariant") => self.ts_tests(c, true),
                            Some(_) if name.rsplit('.').next().is_some_and(|l| l.starts_with("assert")) => self.ts_tests(k, true),
                            _ => Vec::new(),
                        };
                        let to = n.parent().map_or(n.end_byte(), |p| p.end_byte());
                        self.add_facts(&tests, n.end_byte(), to);
                    }
                }
            }
            "internal_module" | "module" => self.ts_namespace(n),
            "ambient_declaration" => {
                let before = std::mem::replace(&mut self.ambient, true);
                for k in kids(n) {
                    self.ts_stmt(k);
                }
                self.ambient = before;
            }
            "lexical_declaration" | "variable_declaration" => {
                let var = n.kind() == "variable_declaration";
                for d in kids(n).into_iter().filter(|k| k.kind() == "variable_declarator") {
                    self.ts_declarator(d, var, n);
                }
            }
            "function_declaration" | "generator_function_declaration" | "function_signature" => {
                let Some(name_node) = child(n, "name") else { return };
                let name = self.text(name_node);
                let first = n.parent().filter(|p| p.kind() == "export_statement").unwrap_or(n).start_position().row + 1;
                let kind = if n.kind() == "function_signature" { FuncKind::Signature } else { FuncKind::Plain };
                let f = self.ts_function(n, &name, kind, (first, name_node.start_position().row + 1), None, This::Unknown);
                let scope = self.scope;
                self.bind_in(scope, &name, B::Func(f), 0, false);
                if !self.strict && scope != self.owner_scope() && n.kind() == "function_declaration" && !has_token(n, "async") {
                    self.hoisted.push((scope, self.block, name, f, n.start_byte() as u32));
                }
            }
            "class_declaration" | "abstract_class_declaration" => {
                let c = self.ts_class(n);
                let name = self.u.class(c).name.clone();
                let scope = self.scope;
                self.bind_in(scope, &name, B::Class(c), 0, false);
            }
            "interface_declaration" => self.ts_interface(n),
            "type_alias_declaration" => {
                let (Some(name), Some(value)) = (child(n, "name"), child(n, "value")) else { return };
                let name = self.text(name);
                let outer = self.scope;
                let inner = self.new_scope(ScopeKind::Block);
                let (params, ty) = self.in_scope(inner, |l| {
                    let params = l.ts_type_parameters(n, inner);
                    (params, l.ts_type(value))
                });
                self.bind_in(outer, &name, B::Alias { ty, params, scope: inner }, 0, false);
            }
            "enum_declaration" => {
                if let Some(name) = child(n, "name") {
                    let name = self.text(name);
                    let ty = self.put_type(T::Prim);
                    let scope = self.scope;
                    self.bind_in(scope, &name, B::Alias { ty, params: Vec::new(), scope }, 0, false);
                }
                if let Some(body) = child(n, "body") {
                    self.ts_exprs(body);
                }
            }
            "import_statement" => self.ts_import(n),
            "import_alias" => {
                let parts = kids(n);
                if let [name, target] = parts[..] {
                    let name = self.text(name);
                    let value = self.ts_path(target);
                    let scope = self.scope;
                    self.bind_in(scope, &name, B::Same(value), 0, false);
                }
            }
            "export_statement" => self.ts_export(n),
            "return_statement" => {
                let value = kids(n).first().map(|v| self.ts_expr(*v)).unwrap_or_else(|| self.put(n, E::Null));
                if let Some(f) = self.func {
                    self.u.funcs[f as usize].returns.push(value);
                    self.ts_returned(f, value);
                }
                self.jump(n, Jump::Return);
            }
            "if_statement" => {
                let (Some(cond), Some(body)) = (child(n, "condition"), child(n, "consequence")) else { return };
                self.ts_expr(cond);
                let (yes, no) = (self.ts_tests(cond, true), self.ts_tests(cond, false));
                self.add_facts(&yes, body.start_byte(), body.end_byte());
                let other = child(n, "alternative").and_then(|a| kids(a).into_iter().find(|k| k.kind() != "comment"));
                let group = self.group(Group::Choice { exhaustive: other.is_some() });
                self.ts_scoped(body, BlockKind::Cond, Role::In(group, Part::Arm));
                match other {
                    Some(other) => {
                        self.add_facts(&no, other.start_byte(), other.end_byte());
                        self.ts_scoped(other, BlockKind::Cond, Role::In(group, Part::Arm));
                    }
                    None => {}
                }
                // what follows runs only after the branch that does not leave
                let to = n.parent().map_or(n.end_byte(), |p| p.end_byte());
                if leaves(body) {
                    self.add_facts_since(&no, other.map_or(n.end_byte(), |o| o.start_byte()), n.end_byte(), to);
                } else if other.is_some_and(leaves) {
                    self.add_facts_since(&yes, body.start_byte(), n.end_byte(), to);
                }
            }
            "while_statement" => {
                let (Some(cond), Some(body)) = (child(n, "condition"), child(n, "body")) else { return };
                let yes = self.ts_tests(cond, true);
                let round = if matches!(self.text(cond).trim_matches(['(', ')', ' ']), "true" | "1") { Round::Endless } else { Round::While };
                self.region(cond.start_byte(), BlockKind::Loop, Role::Loop(round), |l| {
                    if round == Round::While {
                        l.region(cond.start_byte(), BlockKind::Plain, Role::Test, |l| l.ts_expr(cond));
                    }
                    l.add_facts(&yes, body.start_byte(), body.end_byte());
                    // where the condition ends the loop is told by its own region
                    l.ts_scoped(body, BlockKind::Cond, Role::Once);
                });
            }
            "do_statement" => self.region(n.start_byte(), BlockKind::Loop, Role::Loop(Round::Do), |l| {
                if let Some(body) = child(n, "body") {
                    l.ts_scoped(body, BlockKind::Plain, Role::Once);
                }
                if let Some(cond) = child(n, "condition") {
                    l.region(cond.start_byte(), BlockKind::Plain, Role::Test, |l| l.ts_expr(cond));
                }
            }),
            "for_statement" => {
                let scope = self.new_scope(ScopeKind::Block);
                self.in_scope(scope, |l| {
                    if let Some(init) = child(n, "initializer") {
                        l.ts_stmt(init);
                    }
                    // a condition left out has no name
                    let test = child(n, "condition").filter(|k| k.is_named() && k.kind() != "empty_statement");
                    let round = if test.is_some() { Round::While } else { Round::Endless };
                    let at = child(n, "initializer").map_or(n.start_byte(), |i| i.end_byte());
                    l.region(at, BlockKind::Loop, Role::Loop(round), |l| {
                        if let Some(k) = test {
                            l.region(k.start_byte(), BlockKind::Plain, Role::Test, |l| l.ts_stmt(k));
                        }
                        if let Some(k) = child(n, "increment").filter(|k| k.is_named()) {
                            l.region(k.start_byte(), BlockKind::Plain, Role::Update, |l| l.ts_stmt(k));
                        }
                        if let Some(body) = child(n, "body") {
                            l.ts_scoped(body, BlockKind::Cond, Role::Once);
                        }
                    });
                });
            }
            "for_in_statement" => {
                let (Some(left), Some(right)) = (child(n, "left"), child(n, "right")) else { return };
                let value = self.ts_expr(right);
                let of = child(n, "operator").is_some_and(|o| o.kind() == "of");
                let source = if of { Source::Iter(value) } else { Source::Value(None, Some(self.put(n, E::Prim))) };
                let scope = self.new_scope(ScopeKind::Block);
                let declared = child(n, "kind").map(|k| k.kind().to_owned());
                self.in_scope(scope, |l| {
                    l.region(right.end_byte(), BlockKind::Loop, Role::Loop(Round::While), |l| {
                        let at = right.end_byte();
                        match declared.as_deref() {
                            Some("var") => l.ts_pattern(left, Vec::new(), &source, at, true, None),
                            Some(_) => l.ts_pattern(left, Vec::new(), &source, at, false, None),
                            None => l.ts_assign_target(left, &source, at),
                        }
                        if let Some(body) = child(n, "body") {
                            l.ts_scoped(body, BlockKind::Cond, Role::Once);
                        }
                    });
                });
            }
            "try_statement" => {
                let group = self.group(Group::Try);
                if let Some(body) = child(n, "body") {
                    self.ts_scoped(body, BlockKind::Cond, Role::In(group, Part::Body));
                }
                if let Some(handler) = child(n, "handler") {
                    let scope = self.new_scope(ScopeKind::Block);
                    self.in_scope(scope, |l| {
                        l.region(handler.start_byte(), BlockKind::Cond, Role::In(group, Part::Handler), |l| {
                            if let Some(p) = child(handler, "parameter") {
                                l.ts_pattern(p, Vec::new(), &Source::Opaque, p.end_byte(), false, None);
                            }
                            if let Some(body) = child(handler, "body") {
                                l.ts_block(body);
                            }
                        })
                    });
                }
                if let Some(body) = child(n, "finalizer").and_then(|f| child(f, "body")) {
                    self.ts_scoped(body, BlockKind::Plain, Role::In(group, Part::Finally));
                }
            }
            "switch_statement" => {
                if let Some(value) = child(n, "value") {
                    self.ts_expr(value);
                }
                let scope = self.new_scope(ScopeKind::Block);
                self.in_scope(scope, |l| {
                    let cases = child(n, "body").map(kids).unwrap_or_default();
                    let group = l.group(Group::Switch { exhaustive: cases.iter().any(|c| c.kind() == "switch_default") });
                    l.ts_cases(child(n, "value"), &cases);
                    for case in cases {
                        // a case may be entered from the one before
                        l.region(case.start_byte(), BlockKind::Cond, Role::In(group, Part::Arm), |l| {
                            if let Some(v) = child(case, "value") {
                                l.ts_expr(v);
                            }
                            let mut c = case.walk();
                            let body: Vec<Node> = case.children_by_field_name("body", &mut c).collect();
                            for s in body {
                                l.ts_stmt(s);
                            }
                        });
                    }
                });
            }
            "labeled_statement" => {
                if let Some(body) = child(n, "body") {
                    self.label = child(n, "label").map(|l| self.text(l));
                    if matches!(body.kind(), "while_statement" | "do_statement" | "for_statement" | "for_in_statement") {
                        self.ts_stmt(body);
                    } else {
                        self.region(body.start_byte(), BlockKind::Plain, Role::Labeled, |l| l.ts_stmt(body));
                    }
                    self.label = None;
                }
            }
            "throw_statement" => {
                self.ts_exprs(n);
                self.jump(n, Jump::Raise);
            }
            "break_statement" => {
                let label = child(n, "label").map(|l| self.text(l));
                self.jump(n, Jump::Break(label));
            }
            "continue_statement" => {
                let label = child(n, "label").map(|l| self.text(l));
                self.jump(n, Jump::Continue(label));
            }
            "ERROR" => self.ts_block(n),
            "comment" | "empty_statement" | "debugger_statement" | "decorator" => {}
            _ => {
                self.ts_expr(n);
            }
        }
    }

    /// what each case of `switch (x.kind)` says of `x`.
    fn ts_cases(&mut self, value: Option<Node>, cases: &[Node]) {
        let Some((object, member)) = value.and_then(|v| self.ts_member_key(v)) else { return };
        let (mut before, mut labels, mut falls): (Vec<Option<String>>, Vec<Option<String>>, bool) = (Vec::new(), Vec::new(), false);
        for case in cases {
            let mut c = case.walk();
            let body: Vec<Node> = case.children_by_field_name("body", &mut c).collect();
            let default = case.kind() == "switch_default";
            let own = child(*case, "value").and_then(|v| self.ts_constant(v));
            if default {
                labels.push(None);
            } else {
                labels.push(own.clone());
                before.push(own);
            }
            if body.is_empty() {
                continue;
            }
            let field = |label: &Option<String>, is: bool| label.as_ref().map(|l| Check::Field(member.clone(), l.clone(), is));
            let checks: Option<Vec<Check>> = if falls {
                None
            } else if default && labels.len() == 1 {
                before.iter().map(|l| field(l, false)).collect()
            } else {
                labels.iter().map(|l| field(l, true).map(|c| vec![c])).collect::<Option<Vec<_>>>().map(|mut all| if all.len() == 1 { all.remove(0) } else { vec![Check::Any(all)] })
            };
            let facts: Tests = checks.unwrap_or_else(|| vec![Check::Unread]).into_iter().map(|c| (object.clone(), c)).collect();
            self.add_facts(&facts, case.start_byte(), case.end_byte());
            falls = !body.iter().any(|s| leaves(*s));
            labels.clear();
        }
    }

    fn ts_exprs(&mut self, n: Node) {
        for k in kids(n) {
            self.ts_expr(k);
        }
    }

    /// A decorator keeps its own edge; the arguments of a decorator call are values.
    fn ts_decorator(&mut self, n: Node) {
        for k in kids(n) {
            self.ts_quiet(k);
        }
    }

    fn ts_namespace(&mut self, n: Node) {
        let Some(name) = child(n, "name") else { return };
        let Some(body) = child(n, "body") else { return };
        let mut path: Vec<String> = self.text(name).split('.').map(|s| s.trim().to_owned()).collect();
        if name.kind() == "string" {
            // `declare module 'x'`: declarations of another module
            let scope = self.new_scope(ScopeKind::Block);
            self.in_scope(scope, |l| l.region(body.start_byte(), BlockKind::Plain, Role::Once, |l| l.ts_block(body)));
            return;
        }
        path.reverse();
        self.ts_namespace_path(path, body, n);
    }

    fn ts_namespace_path(&mut self, mut path: Vec<String>, body: Node, n: Node) {
        let Some(head) = path.pop() else {
            // the blocks of one namespace share its exported names, not the others
            let exports = self.scope;
            let block = if self.ambient { exports } else { self.new_scope(ScopeKind::Block) };
            self.namespaces.insert(block, exports);
            self.in_scope(block, |l| l.region(body.start_byte(), BlockKind::Plain, Role::Once, |l| l.ts_block(body)));
            return;
        };
        let outer = self.scope;
        // the blocks of one namespace are merged
        let merged = self.u.scopes[outer as usize].binds.get(&head).and_then(|b| b.iter().find_map(|b| match b.kind {
            B::Namespace(s) => Some(s),
            _ => None,
        }));
        let scope = merged.unwrap_or_else(|| {
            let s = self.new_scope(ScopeKind::Block);
            self.bind_in(outer, &head, B::Namespace(s), 0, false);
            s
        });
        self.in_scope(scope, |l| l.ts_namespace_path(path, body, n));
    }

    /// `a`, `a.b.c` read as member accesses.
    fn ts_path(&mut self, n: Node) -> ExprId {
        match n.kind() {
            "nested_identifier" => {
                let (Some(object), Some(property)) = (child(n, "object"), child(n, "property")) else { return self.put(n, E::Unknown) };
                let object = self.ts_path(object);
                let name = self.text(property);
                self.put(n, E::Attr(object, name))
            }
            _ => self.ts_quiet(n),
        }
    }

    fn ts_import(&mut self, n: Node) {
        let scope = self.scope;
        if let Some(clause) = kids(n).into_iter().find(|k| k.kind() == "import_require_clause") {
            if let (Some(name), Some(source)) = (kids(clause).into_iter().find(|k| k.kind() == "identifier"), child(clause, "source")) {
                let (name, module) = (self.text(name), unquote(&self.text(source)).to_owned());
                let value = self.put(n, E::Module(module));
                self.bind_in(scope, &name, B::Same(value), 0, false);
            }
            return;
        }
        let Some(module) = child(n, "source").map(|s| unquote(&self.text(s)).to_owned()) else { return };
        for clause in kids(n).into_iter().filter(|k| k.kind() == "import_clause") {
            for item in kids(clause) {
                match item.kind() {
                    "identifier" => {
                        let name = self.text(item);
                        self.bind_in(scope, &name, B::Import { module: module.clone(), name: Some("default".into()) }, 0, false);
                    }
                    "namespace_import" => {
                        if let Some(name) = kids(item).into_iter().find(|k| k.kind() == "identifier").map(|k| self.text(k)) {
                            self.bind_in(scope, &name, B::Import { module: module.clone(), name: None }, 0, false);
                        }
                    }
                    "named_imports" => {
                        for spec in kids(item).into_iter().filter(|k| k.kind() == "import_specifier") {
                            let Some(imported) = child(spec, "name").map(|k| unquote(&self.text(k)).to_owned()) else { continue };
                            let local = child(spec, "alias").map(|k| self.text(k)).unwrap_or_else(|| imported.clone());
                            self.bind_in(scope, &local, B::Import { module: module.clone(), name: Some(imported) }, 0, false);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn ts_export(&mut self, n: Node) {
        let module = child(n, "source").map(|s| unquote(&self.text(s)).to_owned());
        let export = |l: &mut Self, name: String, e: Export| l.u.exports.entry(name).or_default().push(e);
        if let Some(declaration) = child(n, "declaration") {
            let before: HashMap<String, usize> = self.u.scopes[self.scope as usize].binds.iter().map(|(k, v)| (k.clone(), v.len())).collect();
            self.ts_stmt(declaration);
            let added: Vec<String> = self.u.scopes[self.scope as usize].binds.iter().filter(|(k, v)| before.get(*k).is_none_or(|n| *n < v.len())).map(|(k, _)| k.clone()).collect();
            if let Some(exports) = self.namespaces.get(&self.scope).copied().filter(|e| *e != self.scope) {
                for name in added {
                    let first = before.get(&name).copied().unwrap_or(0);
                    let block = self.u.scopes[self.scope as usize].binds.get_mut(&name).map(|b| b.split_off(first)).unwrap_or_default();
                    if first == 0 {
                        self.u.scopes[self.scope as usize].binds.remove(&name);
                    }
                    self.u.scopes[exports as usize].binds.entry(name).or_default().extend(block);
                }
                return;
            }
            if self.scope != 0 {
                return;
            }
            let default = has_token(n, "default");
            for name in added {
                let exported = if default { "default".to_owned() } else { name.clone() };
                if !self.u.exports.get(&exported).is_some_and(|e| e.iter().any(|x| matches!(x, Export::Local(l) if *l == name))) {
                    export(self, exported, Export::Local(name));
                }
            }
            return;
        }
        if let Some(value) = child(n, "value") {
            let e = self.ts_quiet(value);
            export(self, "default".into(), Export::Value(e));
            return;
        }
        let mut explicit = false;
        for item in kids(n) {
            match item.kind() {
                "export_clause" => {
                    explicit = true;
                    for spec in kids(item).into_iter().filter(|k| k.kind() == "export_specifier") {
                        let Some(local) = child(spec, "name").map(|k| unquote(&self.text(k)).to_owned()) else { continue };
                        let exported = child(spec, "alias").map(|k| unquote(&self.text(k)).to_owned()).unwrap_or_else(|| local.clone());
                        let e = match &module {
                            Some(m) => Export::From(m.clone(), local),
                            None => Export::Local(local),
                        };
                        export(self, exported, e);
                    }
                }
                "namespace_export" => {
                    explicit = true;
                    if let (Some(name), Some(m)) = (kids(item).first().map(|k| unquote(&self.text(*k)).to_owned()), &module) {
                        export(self, name, Export::Module(m.clone()));
                    }
                }
                "identifier" if module.is_none() => {
                    // `export = X`
                    let e = self.ts_quiet(item);
                    self.u.whole_export = Some(e);
                }
                _ => {}
            }
        }
        if let (false, Some(m)) = (explicit, module) {
            self.u.export_stars.push(m);
        }
    }

    fn ts_declarator(&mut self, d: Node, var: bool, statement: Node) {
        let Some(name) = child(d, "name") else { return };
        let ty = child(d, "type").map(|t| self.ts_type(t));
        let value = child(d, "value").map(|v| {
            let e = self.ts_expr(v);
            if let E::Func(f) = self.u.expr(e).kind {
                let first = statement.parent().filter(|p| p.kind() == "export_statement").unwrap_or(statement).start_position().row + 1;
                let func = &mut self.u.funcs[f as usize];
                func.lines = (first as u32, v.start_position().row as u32 + 1);
                func.name = self.src.get(name.start_byte()..name.end_byte()).map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
            }
            if let Some(ty) = ty {
                self.give_context(e, Context::Typed(ty));
            }
            e
        });
        // `const f = () => …` declares the function `f`
        if name.kind() == "identifier" && statement.child(0).is_some_and(|k| k.kind() == "const") {
            if let Some(E::Func(f)) = value.map(|v| self.u.expr(v).kind.clone()) {
                let (scope, name) = (self.scope, self.text(name));
                self.bind_in(scope, &name, B::Func(f), d.end_byte(), false);
                return;
            }
            if let Some(E::Class(c)) = value.map(|v| self.u.expr(v).kind.clone()) {
                let (scope, name) = (self.scope, self.text(name));
                self.bind_in(scope, &name, B::Class(c), d.end_byte(), false);
                return;
            }
        }
        if let (Some(E::Object(o)), "identifier") = (value.map(|v| self.u.expr(v).kind.clone()), name.kind()) {
            self.u.objects[o as usize].name = Some(self.text(name));
        }
        self.ts_pattern(name, Vec::new(), &Source::Value(ty, value), d.end_byte(), var, None);
    }

    /// Binds every name of a declaration pattern.
    fn ts_pattern(&mut self, n: Node, path: Vec<Sel>, source: &Source, at: usize, var: bool, scope: Option<ScopeId>) {
        let target = scope.unwrap_or_else(|| if var { self.ts_var_scope() } else { self.scope });
        match n.kind() {
            "identifier" | "shorthand_property_identifier_pattern" | "undefined" => {
                let name = self.text(n);
                self.bind_in(target, &name, Self::source_bind(source, path), at, false);
            }
            "object_pattern" => {
                let mut taken = false;
                for k in kids(n) {
                    match k.kind() {
                        "shorthand_property_identifier_pattern" => {
                            let mut p = path.clone();
                            p.push(Sel::Key(self.text(k)));
                            self.ts_pattern(k, p, source, at, var, scope);
                        }
                        "pair_pattern" => {
                            let (Some(key), Some(value)) = (child(k, "key"), child(k, "value")) else { continue };
                            if key.kind() == "computed_property_name" {
                                self.ts_exprs(key);
                                self.ts_pattern(value, Vec::new(), &Source::Opaque, at, var, scope);
                                continue;
                            }
                            let mut p = path.clone();
                            p.push(Sel::Key(unquote(&self.text(key)).to_owned()));
                            self.ts_pattern(value, p, source, at, var, scope);
                        }
                        // `{ a = v }`: the property or the default
                        "object_assignment_pattern" => {
                            if let Some(right) = child(k, "right") {
                                self.ts_expr(right);
                            }
                            if let Some(left) = child(k, "left") {
                                let mut p = path.clone();
                                p.push(Sel::Key(self.text(left)));
                                self.ts_default_pattern(left, p, source, at, var, scope);
                            }
                        }
                        _ => {
                            taken = true;
                            self.ts_pattern(k, Vec::new(), &Source::Opaque, at, var, scope);
                        }
                    }
                }
                let _ = taken;
            }
            "array_pattern" => {
                let mut c = n.walk();
                let mut index = 0usize;
                let children: Vec<Node> = n.children(&mut c).collect();
                for k in children {
                    if k.kind() == "," {
                        index += 1;
                        continue;
                    }
                    if !k.is_named() || k.is_extra() {
                        continue;
                    }
                    let mut p = path.clone();
                    if k.kind() == "rest_pattern" {
                        p.push(Sel::Rest);
                        for inner in kids(k) {
                            self.ts_pattern(inner, p.clone(), source, at, var, scope);
                        }
                        continue;
                    }
                    p.push(Sel::At(index));
                    self.ts_pattern(k, p, source, at, var, scope);
                }
            }
            "assignment_pattern" => {
                if let Some(right) = child(n, "right") {
                    self.ts_expr(right);
                }
                if let Some(left) = child(n, "left") {
                    self.ts_default_pattern(left, path, source, at, var, scope);
                }
            }
            "rest_pattern" => {
                for k in kids(n) {
                    self.ts_pattern(k, Vec::new(), &Source::Opaque, at, var, scope);
                }
            }
            _ => {
                for k in kids(n) {
                    self.ts_pattern(k, Vec::new(), &Source::Opaque, at, var, scope);
                }
            }
        }
    }

    /// A name with a default value: the written type of the source still holds in TypeScript; an untyped JavaScript
    /// value may be the default.
    fn ts_default_pattern(&mut self, left: Node, path: Vec<Sel>, source: &Source, at: usize, var: bool, scope: Option<ScopeId>) {
        let opaque = Source::Opaque;
        let source = if self.u.lang == Lang::TypeScript { source } else { &opaque };
        let path = if matches!(source, Source::Opaque) { Vec::new() } else { path };
        self.ts_pattern(left, path, source, at, var, scope);
    }

    fn ts_var_scope(&self) -> ScopeId {
        self.owner_scope()
    }

    fn ts_assign_target(&mut self, n: Node, source: &Source, at: usize) {
        match n.kind() {
            "identifier" | "shorthand_property_identifier_pattern" | "undefined" => {
                let name = self.text(n);
                self.pending.push((self.scope, self.block, name, Self::source_bind(source, Vec::new()), at as u32));
            }
            "parenthesized_expression" | "non_null_expression" => {
                for k in kids(n) {
                    self.ts_assign_target(k, source, at);
                }
            }
            "subscript_expression" => {
                let written = self.ts_expr(n);
                let (Some(object), Some(index)) = (child(n, "object"), child(n, "index")) else { return };
                if let E::Index(target, literal) = self.u.expr(written).kind.clone() {
                    let member = match literal {
                        Some(Sel::Key(name)) => Some(name),
                        Some(_) => None,
                        None => Some(ANY_MEMBER.to_owned()),
                    };
                    if let Some(member) = member {
                        let key = (member == ANY_MEMBER).then(|| self.ts_quiet(index));
                        self.write_with(target, &member, Self::source_bind(source, Vec::new()), at, key, false);
                    }
                }
                if let Some(key) = self.ts_key(object) {
                    let class = self.ts_this_class();
                    let how = match source {
                        Source::Value(_, Some(value)) => {
                            let k = self.put(index, E::Prim);
                            Growth::Pair(k, *value)
                        }
                        _ => Growth::Unknown,
                    };
                    self.grow(key, class, how);
                }
            }
            "member_expression" => {
                let written = self.ts_quiet(n);
                if let Some((object, member)) = self.attribute(written) {
                    self.write(object, &member, Self::source_bind(source, Vec::new()), at);
                }
                let Some(key) = self.ts_key(n) else { return };
                if let (Some(attr), This::Class(c, is_static)) = (key.strip_prefix("this."), self.this) {
                    if !attr.contains('.') {
                        // `this.m = this.m.bind(this)` keeps the method
                        if let Source::Value(_, Some(v)) = source {
                            if let E::Call { callee, .. } = &self.u.expr(*v).kind {
                                if matches!(&self.u.expr(*callee).kind, E::Attr(o, bind) if bind == "bind" && super::eval::key_of(&self.u, *o).as_deref() == Some(key.as_str())) {
                                    return;
                                }
                            }
                        }
                        let (ty, value) = match source {
                            Source::Value(ty, value) => (*ty, *value),
                            _ => (None, Some(self.put(n, E::Unknown))),
                        };
                        self.u.classes[c as usize].fields.entry(attr.to_owned()).or_default().push(Field { ty, value, path: Vec::new(), is_static, assigned: true, func: self.func, at: at as u32, block: self.block });
                    }
                }
            }
            // `({ a, b: c } = v)`: each name takes a part of the value
            "object_pattern" if matches!(source, Source::Value(_, Some(_))) => {
                for k in kids(n) {
                    let part = match k.kind() {
                        "shorthand_property_identifier_pattern" => Some((self.text(k), k)),
                        "pair_pattern" => child(k, "key").filter(|key| key.kind() != "computed_property_name").zip(child(k, "value"))
                            .filter(|(_, v)| v.kind() == "identifier").map(|(key, v)| (unquote(&self.text(key)).to_owned(), v)),
                        _ => None,
                    };
                    let Some((key, target)) = part else {
                        self.ts_assign_target(k, &Source::Opaque, at);
                        continue;
                    };
                    let name = self.text(target);
                    self.pending.push((self.scope, self.block, name, Self::source_bind(source, vec![Sel::Key(key)]), at as u32));
                }
            }
            "object_pattern" | "array_pattern" | "object" | "array" | "assignment_pattern" | "rest_pattern" | "spread_element" | "pair" | "pair_pattern" | "object_assignment_pattern" => {
                for k in kids(n) {
                    if !matches!(k.kind(), "property_identifier" | "string" | "number" | "computed_property_name") {
                        self.ts_assign_target(k, &Source::Opaque, at);
                    }
                }
            }
            "shorthand_property_identifier" => {
                let name = self.text(n);
                self.pending.push((self.scope, self.block, name, B::Opaque, at as u32));
            }
            _ => {
                self.ts_expr(n);
            }
        }
    }

    fn ts_this_class(&self) -> Option<ClassId> {
        match self.this {
            This::Class(c, _) => Some(c),
            _ => None,
        }
    }

    fn ts_type_parameters(&mut self, n: Node, scope: ScopeId) -> Vec<String> {
        let mut names = Vec::new();
        for p in child(n, "type_parameters").map(kids).unwrap_or_default().into_iter().filter(|k| k.kind() == "type_parameter") {
            let Some(name) = child(p, "name").map(|k| self.text(k)) else { continue };
            let bound = child(p, "constraint").and_then(|c| kids(c).into_iter().next()).map(|t| self.in_scope(scope, |l| l.ts_type(t)));
            let default = child(p, "value").map(|t| self.in_scope(scope, |l| l.ts_type(t)));
            self.bind_in(scope, &name, B::TypeParam(bound, default), 0, false);
            names.push(name);
        }
        names
    }

    /// Lowers a function; its parameters, its body and what `this` is inside.
    fn ts_function(&mut self, n: Node, name: &str, kind: FuncKind, lines: (usize, usize), class: Option<ClassId>, this: This) -> FuncId {
        let f = self.new_func(name, kind, lines);
        let scope = self.new_scope(ScopeKind::Func(f));
        let mut this = this;
        if let Some(c) = self.class_at.get(&n.start_byte()).copied().filter(|_| matches!(n.kind(), "function_declaration" | "function_expression" | "function")) {
            this = This::Class(c, false);
            self.u.funcs[f as usize].builds = Some(c);
            self.u.classes[c as usize].maker = Some(f);
            self.u.classes[c as usize].methods.insert("constructor".to_owned(), vec![f]);
        }
        {
            let func = &mut self.u.funcs[f as usize];
            func.scope = scope;
            func.class = class;
            func.is_async = has_token(n, "async");
            func.is_static = has_token(n, "static");
            func.is_generator = has_token(n, "*") || n.kind().starts_with("generator");
            func.is_property = kind == FuncKind::Getter;
        }
        let before_this = std::mem::replace(&mut self.this, this);
        let before_func = self.func.replace(f);
        let strict = self.strict;
        self.strict |= class.is_some() || child(n, "body").is_some_and(|b| b.kind() == "statement_block" && self.ts_directive(b));
        // a declaration is callable before its place: 0
        let at = if kind == FuncKind::Plain { 0 } else { n.start_byte() };
        self.region(at, BlockKind::Func, Role::Frame, |l| {
            l.in_scope(scope, |l| {
                let tparams = l.ts_type_parameters(n, scope);
                l.u.funcs[f as usize].tparams = tparams;
                if let Some(p) = child(n, "parameter") {
                    let name = l.text(p);
                    l.bind_in(scope, &name, B::Param(f, 0, Vec::new()), 0, false);
                    l.u.funcs[f as usize].params.push(Param { name, ty: None, default: None, star: Star::No, optional: false, keyword_only: false, doc: None });
                }
                for p in child(n, "parameters").map(kids).unwrap_or_default() {
                    l.ts_parameter(f, scope, p, class, kind);
                }
                let ret = child(n, "return_type").map(|t| l.ts_type(t));
                l.u.funcs[f as usize].ret = ret;
                if l.u.lang == Lang::JavaScript {
                    if let Some(doc) = l.ts_doc(n) {
                        l.ts_doc_types(f, &doc);
                    }
                }
                match child(n, "body") {
                    Some(b) if b.kind() == "statement_block" => {
                        l.u.funcs[f as usize].stub = kids(b).iter().all(|s| s.kind() == "throw_statement") && !kids(b).is_empty();
                        l.ts_block(b)
                    }
                    Some(b) => {
                        let value = l.ts_expr(b);
                        l.u.funcs[f as usize].returns.push(value);
                        l.ts_returned(f, value);
                    }
                    None => l.u.funcs[f as usize].stub = true,
                }
            });
        });
        self.strict = strict;
        self.func = before_func;
        self.this = before_this;
        f
    }

    fn ts_returned(&mut self, f: FuncId, value: ExprId) {
        let func = self.u.func(f);
        if let (Some(ty), false) = (func.ret, func.is_generator) {
            self.give_context(value, Context::Returned(ty, func.is_async));
        }
    }

    /// The JSDoc comment written before a definition.
    fn ts_doc(&self, n: Node) -> Option<String> {
        let mut at = n;
        loop {
            let mut before = at.prev_sibling();
            while let Some(b) = before.filter(|b| b.kind() == "decorator") {
                before = b.prev_sibling();
            }
            if let Some(b) = before.filter(|b| b.kind() == "comment") {
                return Some(self.text(b)).filter(|t| t.starts_with("/**"));
            }
            at = at.parent().filter(|p| matches!(p.kind(), "export_statement" | "lexical_declaration" | "variable_declaration" | "variable_declarator" | "assignment_expression" | "expression_statement" | "pair" | "public_field_definition" | "field_definition"))?;
        }
    }

    /// The types `@param {T} name` and `@returns {T}` give a JavaScript function.
    fn ts_doc_types(&mut self, f: FuncId, doc: &str) {
        let text = doc.lines().map(|l| l.trim_start().trim_start_matches('*').trim_start_matches("/**")).collect::<Vec<_>>().join(" ");
        for tag in text.split('@').skip(1) {
            let (name, rest) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
            if !matches!(name, "param" | "arg" | "argument" | "returns" | "return") {
                continue;
            }
            let Some(rest) = rest.trim_start().strip_prefix('{') else { continue };
            let mut depth = 1;
            let Some(end) = rest.find(|c| {
                depth += match c {
                    '{' => 1,
                    '}' => -1,
                    _ => 0,
                };
                depth == 0
            }) else { continue };
            let written = rest[..end].trim().trim_start_matches(['?', '!']).trim_end_matches('=').replace(".<", "<");
            let Some(ty) = self.ts_written(&written) else { continue };
            if matches!(name, "returns" | "return") {
                self.u.funcs[f as usize].doc = Some(ty);
                continue;
            }
            let param = rest[end + 1..].trim_start().trim_start_matches('[');
            let param: String = param.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$').collect();
            if let Some(p) = self.u.funcs[f as usize].params.iter_mut().find(|p| !param.is_empty() && p.name == param) {
                p.doc = Some(ty);
            }
        }
    }

    /// A type written in a comment.
    fn ts_written(&mut self, written: &str) -> Option<TypeId> {
        let source = format!("type T = {written};").into_bytes();
        let mut parser = Parser::new();
        parser.set_language(&codegraph_typescript::tree_sitter_language("doc.ts")).ok()?;
        let tree = parser.parse(&source, None)?;
        if tree.root_node().has_error() {
            return None;
        }
        let alias = kids(tree.root_node()).into_iter().next().filter(|k| k.kind() == "type_alias_declaration")?;
        let before = std::mem::replace(&mut self.src, std::rc::Rc::new(source));
        // positions of the comment's own text: no function of it counts
        let out = child(alias, "value").filter(|v| v.kind() != "object_type").map(|v| self.ts_type(v));
        self.src = before;
        out
    }

    fn ts_parameter(&mut self, f: FuncId, scope: ScopeId, p: Node, class: Option<ClassId>, kind: FuncKind) {
        if p.kind() == "decorator" || p.kind() == "comment" {
            return;
        }
        for d in kids(p).into_iter().filter(|k| k.kind() == "decorator") {
            self.ts_decorator(d);
        }
        let pattern = child(p, "pattern").or_else(|| child(p, "name")).unwrap_or(p);
        let ty = child(p, "type").map(|t| self.ts_type(t));
        if pattern.kind() == "this" {
            if let Some(ty) = ty {
                self.this = This::Typed(ty);
            }
            return;
        }
        let mut default = child(p, "value").map(|v| self.ts_expr(v));
        let index = self.u.funcs[f as usize].params.len();
        let (mut pattern, mut star) = (pattern, Star::No);
        if pattern.kind() == "assignment_pattern" {
            default = child(pattern, "right").map(|v| self.ts_expr(v));
            pattern = child(pattern, "left").unwrap_or(pattern);
        }
        if pattern.kind() == "rest_pattern" {
            star = Star::Args;
            pattern = kids(pattern).into_iter().next().unwrap_or(pattern);
        }
        let name = if pattern.kind() == "identifier" { self.text(pattern) } else { String::new() };
        let optional = p.kind() == "optional_parameter" || default.is_some();
        self.u.funcs[f as usize].params.push(Param { name: name.clone(), ty, default, star, optional, keyword_only: false, doc: None });
        self.ts_pattern(pattern, Vec::new(), &Source::Param(f, index), 0, false, Some(scope));
        // `constructor(private x: T)` declares the field `x`
        let property = kids(p).iter().any(|k| matches!(k.kind(), "accessibility_modifier" | "override_modifier")) || has_token(p, "readonly");
        if let (Some(c), true, FuncKind::Constructor) = (class, property, kind) {
            let value = self.put(p, E::Name(name.clone()));
            self.u.classes[c as usize].fields.entry(name).or_default().push(Field { ty, value: Some(value), path: Vec::new(), is_static: false, assigned: false, func: None, at: 0, block: 0 });
        }
    }

    fn ts_heritage(&mut self, n: Node, class: ClassId) {
        for h in kids(n).into_iter().filter(|k| k.kind() == "class_heritage") {
            for clause in kids(h) {
                match clause.kind() {
                    "extends_clause" => {
                        let args = child(clause, "type_arguments").map(kids).unwrap_or_default().into_iter().map(|t| self.ts_type(t)).collect();
                        if let Some(value) = child(clause, "value") {
                            let e = self.ts_expr(value);
                            self.u.classes[class as usize].bases.push((e, args));
                        }
                    }
                    "implements_clause" => {}
                    // JavaScript: the expression itself
                    _ => {
                        let e = self.ts_expr(clause);
                        self.u.classes[class as usize].bases.push((e, Vec::new()));
                    }
                }
            }
        }
    }

    fn ts_class(&mut self, n: Node) -> ClassId {
        let name_node = child(n, "name");
        let name = name_node.map(|k| self.text(k)).unwrap_or_default();
        let mut first = n.parent().filter(|p| p.kind() == "export_statement").unwrap_or(n).start_position().row + 1;
        let mut c = n.walk();
        let decorators: Vec<Node> = n.children_by_field_name("decorator", &mut c).collect();
        for d in decorators {
            first = first.min(d.start_position().row + 1);
            self.ts_decorator(d);
        }
        let class = self.u.classes.len() as ClassId;
        self.class_at.insert(n.start_byte(), class);
        let scope = self.new_scope(ScopeKind::Class(class));
        self.u.classes.push(Class {
            name: name.clone(),
            lines: (first as u32, name_node.unwrap_or(n).start_position().row as u32 + 1),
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
        self.in_scope(scope, |l| {
            if !name.is_empty() {
                l.bind_in(scope, &name, B::Class(class), 0, false);
            }
            let tparams = l.ts_type_parameters(n, scope);
            l.u.classes[class as usize].tparams = tparams;
            l.ts_heritage(n, class);
            if let Some(body) = child(n, "body") {
                l.ts_members(body, class);
            }
        });
        class
    }

    fn ts_member_name(&self, n: Node) -> Option<String> {
        let name = child(n, "name")?;
        (name.kind() != "computed_property_name").then(|| unquote(&self.text(name)).to_owned())
    }

    fn ts_members(&mut self, body: Node, class: ClassId) {
        let mut first: Option<usize> = None;
        for m in kids(body) {
            let row = m.start_position().row + 1;
            if m.kind() == "decorator" {
                self.ts_decorator(m);
                first = Some(first.unwrap_or(row));
                continue;
            }
            let start = first.take().unwrap_or(row);
            match m.kind() {
                "method_definition" | "abstract_method_signature" | "method_signature" => {
                    let is_static = has_token(m, "static");
                    let name = self.ts_member_name(m);
                    let name_row = child(m, "name").map_or(row, |k| k.start_position().row + 1);
                    if name.is_none() {
                        if let Some(k) = child(m, "name") {
                            self.ts_exprs(k);
                        }
                    }
                    let kind = if m.kind() != "method_definition" {
                        FuncKind::Signature
                    } else if has_token(m, "get") {
                        FuncKind::Getter
                    } else if has_token(m, "set") {
                        FuncKind::Setter
                    } else if name.as_deref() == Some("constructor") && !is_static {
                        FuncKind::Constructor
                    } else {
                        FuncKind::Method
                    };
                    let written = name.clone().unwrap_or_default();
                    let f = self.ts_function(m, &written, kind, (start, name_row), Some(class), This::Class(class, is_static));
                    if let Some(name) = name.filter(|_| kind != FuncKind::Setter) {
                        self.u.classes[class as usize].methods.entry(name).or_default().push(f);
                    }
                }
                "public_field_definition" => {
                    let is_static = has_token(m, "static");
                    let written = child(m, "type").map(|t| self.ts_type(t));
                    let ty = written.or_else(|| child(m, "value").and_then(|v| self.ts_constant_type(v, has_token(m, "readonly"))));
                    let before = std::mem::replace(&mut self.this, This::Class(class, is_static));
                    let before_func = self.func.take();
                    let value = child(m, "value").map(|v| self.region(v.start_byte(), BlockKind::Func, Role::Frame, |l| l.ts_expr(v)));
                    self.func = before_func;
                    self.this = before;
                    let Some(name) = self.ts_member_name(m) else { continue };
                    if let Some(E::Func(f)) = value.map(|v| self.u.expr(v).kind.clone()) {
                        // the function may start lines after the name, past a long written type
                        let value_row = child(m, "value").map_or(row, |k| k.start_position().row + 1);
                        let func = &mut self.u.funcs[f as usize];
                        func.name = name.clone();
                        func.lines = (start as u32, value_row as u32);
                    }
                    if let (Some(ty), Some(value)) = (written, value) {
                        self.give_context(value, Context::Typed(ty));
                    }
                    self.u.classes[class as usize].fields.entry(name).or_default().push(Field { ty, value, path: Vec::new(), is_static, assigned: false, func: None, at: 0, block: 0 });
                }
                "class_static_block" => {
                    let before = std::mem::replace(&mut self.this, This::Class(class, true));
                    let before_func = self.func.take();
                    if let Some(b) = child(m, "body") {
                        let scope = self.new_scope(ScopeKind::Block);
                        self.in_scope(scope, |l| l.region(b.start_byte(), BlockKind::Func, Role::Frame, |l| l.ts_block(b)));
                    }
                    self.func = before_func;
                    self.this = before;
                }
                // `(x: T): R` of an interface: the type of a function
                "call_signature" => {
                    let f = self.ts_function(m, CALLED, FuncKind::Signature, (start, start), Some(class), This::Class(class, false));
                    self.u.classes[class as usize].methods.entry(CALLED.to_owned()).or_default().push(f);
                }
                "property_signature" => {
                    let ty = child(m, "type").map(|t| self.ts_type(t));
                    if let Some(name) = self.ts_member_name(m) {
                        self.u.classes[class as usize].fields.entry(name).or_default().push(Field { ty, value: None, path: Vec::new(), is_static: false, assigned: false, func: None, at: 0, block: 0 });
                    }
                }
                _ => {}
            }
        }
    }

    fn ts_interface(&mut self, n: Node) {
        let Some(name_node) = child(n, "name") else { return };
        let name = self.text(name_node);
        let first = n.parent().filter(|p| p.kind() == "export_statement").unwrap_or(n).start_position().row + 1;
        let class = self.u.classes.len() as ClassId;
        let outer = self.scope;
        let scope = self.new_scope(ScopeKind::Class(class));
        self.u.classes.push(Class {
            name: name.clone(),
            lines: (first as u32, name_node.start_position().row as u32 + 1),
            scope,
            interface: true,
            tparams: Vec::new(),
            bases: Vec::new(),
            base_types: Vec::new(),
            open_bases: false,
            methods: HashMap::new(),
            fields: HashMap::new(),
            maker: None,
        });
        self.in_scope(scope, |l| {
            let tparams = l.ts_type_parameters(n, scope);
            l.u.classes[class as usize].tparams = tparams;
            for clause in kids(n).into_iter().filter(|k| k.kind() == "extends_type_clause") {
                for t in kids(clause) {
                    let ty = l.ts_type(t);
                    l.u.classes[class as usize].base_types.push(ty);
                }
            }
            if let Some(body) = child(n, "body") {
                l.ts_members(body, class);
            }
        });
        self.bind_in(outer, &name, B::Class(class), 0, false);
    }

    fn ts_type_path(&mut self, t: Node) -> (Vec<String>, Vec<TypeId>) {
        match t.kind() {
            "generic_type" => {
                let path = child(t, "name").map(|k| self.text(k)).unwrap_or_default();
                let args = child(t, "type_arguments").map(kids).unwrap_or_default().into_iter().map(|a| self.ts_type(a)).collect();
                (path.split('.').map(|s| s.trim().to_owned()).collect(), args)
            }
            _ => (self.text(t).split('.').map(|s| s.trim().to_owned()).collect(), Vec::new()),
        }
    }

    /// `x`, `this.x`, `a.b.c`
    fn ts_key(&self, n: Node) -> Option<String> {
        match n.kind() {
            "identifier" => Some(self.text(n)),
            "this" => Some("this".into()),
            "member_expression" => Some(format!("{}.{}", self.ts_key(child(n, "object")?)?, self.text(child(n, "property")?))),
            "parenthesized_expression" | "non_null_expression" => self.ts_key(kids(n).into_iter().next()?),
            _ => None,
        }
    }

    /// The constant an expression writes: a string, a number, `Kind.A`.
    fn ts_constant(&self, n: Node) -> Option<String> {
        match n.kind() {
            "string" => Some(unquote(&self.text(n)).to_owned()),
            "number" | "true" | "false" => Some(self.text(n)),
            "member_expression" if self.ts_key(n).is_some_and(|k| k.chars().next().is_some_and(char::is_uppercase)) => self.ts_key(n),
            _ => None,
        }
    }

    /// `readonly kind = 'a'`, `kind = 'a' as const`: the constant is the type of the member.
    fn ts_constant_type(&mut self, value: Node, readonly: bool) -> Option<TypeId> {
        let fixed = value.kind() == "as_expression" && self.text(value).ends_with("const");
        let inner = if fixed { kids(value).into_iter().next()? } else { value };
        if !readonly && !fixed {
            return None;
        }
        let constant = self.ts_constant(inner)?;
        let literal = T::Literal(constant);
        Some(self.put_type(literal))
    }

    /// The object and the last name of `a.b.kind`.
    fn ts_member_key(&self, n: Node) -> Option<(String, String)> {
        let n = if matches!(n.kind(), "parenthesized_expression" | "non_null_expression") { kids(n).into_iter().next()? } else { n };
        if n.kind() != "member_expression" {
            return None;
        }
        Some((self.ts_key(child(n, "object")?)?, self.text(child(n, "property")?)))
    }

    /// What holds where the condition is true, or false.
    fn ts_tests(&mut self, n: Node, positive: bool) -> Tests {
        match n.kind() {
            "parenthesized_expression" | "non_null_expression" => kids(n).into_iter().next().map(|k| self.ts_tests(k, positive)).unwrap_or_default(),
            "unary_expression" if has_token(n, "!") => child(n, "argument").map(|k| self.ts_tests(k, !positive)).unwrap_or_default(),
            "binary_expression" => {
                let (Some(left), Some(right)) = (child(n, "left"), child(n, "right")) else { return Vec::new() };
                let op = child(n, "operator").map(|o| o.kind().to_owned()).unwrap_or_default();
                match op.as_str() {
                    "&&" | "||" => {
                        let (mut a, b) = (self.ts_tests(left, positive), self.ts_tests(right, positive));
                        if (op == "&&") != positive {
                            return either(a, b);
                        }
                        a.extend(b);
                        a
                    }
                    "instanceof" => match (self.ts_key(left), matches!(right.kind(), "identifier" | "member_expression")) {
                        (Some(key), true) => {
                            let class = self.ts_quiet(right);
                            vec![(key, Check::Is(vec![class], positive))]
                        }
                        (Some(key), false) => vec![(key, Check::Unread)],
                        _ => Vec::new(),
                    },
                    "===" | "==" | "!==" | "!=" => self.ts_equal(left, right, positive != op.starts_with('!')),
                    "in" => self.ts_key(right).map(|key| (key, self.ts_constant(left).map_or(Check::Unread, |name| Check::Has(name, positive)))).into_iter().collect(),
                    _ => Vec::new(),
                }
            }
            "call_expression" => {
                let Some(function) = child(n, "function").filter(|f| self.ts_key(*f).is_some()) else { return Vec::new() };
                let receiver = (function.kind() == "member_expression").then(|| child(function, "object").and_then(|o| self.ts_key(o))).flatten();
                let mut places: Vec<(String, Option<usize>)> = receiver.into_iter().map(|key| (key, None)).collect();
                let arguments = child(n, "arguments").map(kids).unwrap_or_default();
                places.extend(arguments.iter().enumerate().filter_map(|(i, a)| Some((self.ts_key(*a)?, Some(i)))));
                if places.is_empty() {
                    return Vec::new();
                }
                let callee = self.ts_quiet(function);
                places.into_iter().map(|(key, place)| (key, Check::Guard(callee, place, positive))).collect()
            }
            // a member that is there, or true
            "member_expression" => self.ts_member_key(n).map(|(object, _)| (object, Check::Unread)).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    /// `x.kind === 'a'`, `typeof x === 'string'`, `a === b`
    fn ts_equal(&self, left: Node, right: Node, equal: bool) -> Tests {
        let null = |n: Node| matches!(n.kind(), "null" | "undefined") || n.kind() == "identifier" && self.text(n) == "undefined";
        for (value, constant) in [(left, right), (right, left)] {
            if null(constant) {
                return self.ts_member_key(value).map(|(object, _)| (object, Check::Unread)).into_iter().collect();
            }
            let Some(written) = self.ts_constant(constant) else { continue };
            if value.kind() == "unary_expression" && has_token(value, "typeof") {
                return child(value, "argument").and_then(|a| self.ts_key(a)).map(|key| (key, Check::Typeof(written, equal))).into_iter().collect();
            }
            if let Some((object, member)) = self.ts_member_key(value) {
                return vec![(object, Check::Field(member, written, equal))];
            }
        }
        [left, right].into_iter().filter_map(|n| self.ts_key(n)).map(|key| (key, Check::Unread)).collect()
    }

    fn ts_expr(&mut self, n: Node) -> ExprId {
        if self.depth > MAX_DEPTH {
            return self.put(n, E::Unknown);
        }
        self.depth += 1;
        let out = self.ts_expr_inner(n);
        self.depth -= 1;
        out
    }

    /// An expression that is not used as a value there (called, written, tested, exported, decorated with).
    fn ts_quiet(&mut self, n: Node) -> ExprId {
        self.quiet = true;
        self.ts_expr(n)
    }

    fn ts_same(&mut self, n: Node, quiet: bool) -> ExprId {
        self.quiet = quiet;
        let inner = kids(n).first().map(|k| self.ts_expr(*k)).unwrap_or_else(|| self.put(n, E::Unknown));
        self.put(n, E::Same(inner))
    }

    fn ts_expr_inner(&mut self, n: Node) -> ExprId {
        let quiet = std::mem::take(&mut self.quiet);
        let exporting = std::mem::take(&mut self.exporting);
        match n.kind() {
            "identifier" | "shorthand_property_identifier" => {
                let name = self.text(n);
                self.put_value(n, if name == "undefined" { E::Null } else { E::Name(name) }, quiet)
            }
            "undefined" | "null" => self.put(n, E::Null),
            "string" => {
                let text = unquote(&self.text(n)).to_owned();
                self.put(n, E::Text(text))
            }
            "number" | "true" | "false" | "regex" => self.put(n, E::Prim),
            "template_string" => {
                for k in kids(n) {
                    if k.kind() == "template_substitution" {
                        self.ts_exprs(k);
                    }
                }
                self.put(n, E::Prim)
            }
            "this" => self.put(n, E::This(self.this)),
            "super" => {
                let kind = match self.this {
                    This::Class(c, is_static) => E::Super(c, is_static),
                    _ => E::Unknown,
                };
                self.put(n, kind)
            }
            "member_expression" => {
                let (Some(object), Some(property)) = (child(n, "object"), child(n, "property")) else { return self.put(n, E::Unknown) };
                let name = self.text(property);
                // `f.call(x)` calls `f`
                self.quiet = matches!(name.as_str(), "call" | "apply");
                let object = self.ts_expr(object);
                self.put_value(n, E::Attr(object, name), quiet)
            }
            "subscript_expression" => {
                let (Some(object), Some(index)) = (child(n, "object"), child(n, "index")) else { return self.put(n, E::Unknown) };
                let object = self.ts_expr(object);
                self.ts_expr(index);
                let literal = match index.kind() {
                    "number" => self.text(index).parse().ok().map(Sel::At),
                    "string" => Some(Sel::Key(unquote(&self.text(index)).to_owned())),
                    _ => None,
                };
                self.put(n, E::Index(object, literal))
            }
            "call_expression" => self.ts_call(n),
            "new_expression" => {
                let callee = child(n, "constructor").map(|c| self.ts_quiet(c)).unwrap_or_else(|| self.put(n, E::Unknown));
                let args = self.ts_arguments(child(n, "arguments"));
                let targs = child(n, "type_arguments").map(kids).unwrap_or_default().into_iter().map(|t| self.ts_type(t)).collect();
                let call = self.put(n, E::New { callee, args: args.clone(), targs });
                self.link_arguments(call, &args);
                self.site(n, call);
                call
            }
            "arrow_function" | "function_expression" | "generator_function" | "function" => {
                // only an arrow function keeps the `this` around it
                let mut this = if n.kind() == "arrow_function" { self.this } else { This::Unknown };
                let name = child(n, "name").map(|k| self.text(k)).unwrap_or_default();
                let row = n.start_position().row + 1;
                let member = self.members_of.remove(&n.start_byte());
                if let (Some((c, ..)), true) = (&member, n.kind() != "arrow_function") {
                    this = This::Class(*c, false);
                }
                let f = self.ts_function(n, &name, FuncKind::Value, (row, row), None, this);
                if let Some((c, member, first)) = member {
                    let func = &mut self.u.funcs[f as usize];
                    (func.name, func.lines, func.class) = (member, (first as u32, row as u32), Some(c));
                }
                if !name.is_empty() {
                    let scope = self.u.func(f).scope;
                    if !self.bound(scope, &name) {
                        self.bind_in(scope, &name, B::Func(f), 0, true);
                    }
                }
                self.put(n, E::Func(f))
            }
            "class" => {
                let c = self.ts_class(n);
                self.put(n, E::Class(c))
            }
            "object" => self.ts_object(n, exporting),
            "array" => {
                let items = kids(n).into_iter().map(|k| self.ts_expr(k)).collect();
                self.put(n, E::List(items))
            }
            "spread_element" => {
                let inner = kids(n).first().map(|k| self.ts_expr(*k)).unwrap_or_else(|| self.put(n, E::Unknown));
                self.put(n, E::Spread(inner))
            }
            "satisfies_expression" => {
                let same = self.ts_same(n, quiet);
                if let Some(t) = kids(n).get(1) {
                    let ty = self.ts_type(*t);
                    self.give_context(same, Context::Typed(ty));
                }
                same
            }
            "parenthesized_expression" | "non_null_expression" | "instantiation_expression" => self.ts_same(n, quiet),
            "as_expression" => {
                let parts = kids(n);
                let value = parts.first().map(|k| self.ts_expr(*k)).unwrap_or_else(|| self.put(n, E::Unknown));
                // `as const` keeps the type
                match parts.get(1) {
                    Some(t) => {
                        let ty = self.ts_type(*t);
                        self.give_context(value, Context::Typed(ty));
                        self.put(n, E::Cast(ty))
                    }
                    None => self.put(n, E::Same(value)),
                }
            }
            "type_assertion" => {
                let parts = kids(n);
                for k in parts.iter().filter(|k| k.kind() != "type_arguments") {
                    self.ts_expr(*k);
                }
                let ty = parts.iter().find(|k| k.kind() == "type_arguments").and_then(|k| kids(*k).into_iter().next()).map(|t| self.ts_type(t));
                self.put(n, ty.map_or(E::Unknown, E::Cast))
            }
            "ternary_expression" => {
                let (Some(cond), Some(a), Some(b)) = (child(n, "condition"), child(n, "consequence"), child(n, "alternative")) else { return self.put(n, E::Unknown) };
                self.ts_expr(cond);
                let (yes, no) = (self.ts_tests(cond, true), self.ts_tests(cond, false));
                self.add_facts(&yes, a.start_byte(), a.end_byte());
                self.add_facts(&no, b.start_byte(), b.end_byte());
                let group = self.group(Group::Choice { exhaustive: true });
                let a = self.region(a.start_byte(), BlockKind::Cond, Role::In(group, Part::Arm), |l| l.ts_expr(a));
                let b = self.region(b.start_byte(), BlockKind::Cond, Role::In(group, Part::Arm), |l| l.ts_expr(b));
                self.put(n, E::Alt(vec![a, b]))
            }
            "binary_expression" => {
                let (Some(left), Some(right)) = (child(n, "left"), child(n, "right")) else { return self.put(n, E::Unknown) };
                let op = child(n, "operator").map(|o| o.kind().to_owned()).unwrap_or_default();
                let l = self.ts_expr(left);
                if matches!(op.as_str(), "&&" | "||") {
                    let tests = self.ts_tests(left, op == "&&");
                    self.add_facts(&tests, right.start_byte(), right.end_byte());
                }
                // under `&&` the right side ran wherever the whole is true; the other operators always run it
                let role = if matches!(op.as_str(), "||" | "??") { Role::Maybe } else { Role::Once };
                let r = self.region(right.start_byte(), BlockKind::Cond, role, |x| x.ts_expr(right));
                self.put(n, match op.as_str() {
                    "||" | "??" => E::Alt(vec![l, r]),
                    // an object is always truthy: the value is the right side, or a falsy primitive
                    "&&" => E::Same(r),
                    _ => E::Prim,
                })
            }
            "unary_expression" | "update_expression" => {
                self.ts_exprs(n);
                if has_token(n, "void") {
                    return self.put(n, E::Null);
                }
                if n.kind() == "update_expression" {
                    if let Some(k) = child(n, "argument") {
                        let prim = self.put(n, E::Prim);
                        self.ts_assign_target(k, &Source::Value(None, Some(prim)), n.end_byte());
                    }
                }
                self.put(n, E::Prim)
            }
            "await_expression" => {
                let inner = kids(n).first().map(|k| self.ts_expr(*k)).unwrap_or_else(|| self.put(n, E::Unknown));
                self.put(n, E::Await(inner))
            }
            "yield_expression" => {
                let value = kids(n).first().map(|k| self.ts_expr(*k)).unwrap_or_else(|| self.put(n, E::Null));
                let value = if has_token(n, "*") { self.put(n, E::Spread(value)) } else { value };
                if let Some(f) = self.func {
                    self.u.funcs[f as usize].yields.push(value);
                }
                self.put(n, E::Yield)
            }
            "sequence_expression" => {
                let last = kids(n).into_iter().map(|k| self.ts_expr(k)).last();
                let kind = last.map_or(E::Unknown, E::Same);
                self.put(n, kind)
            }
            "assignment_expression" => {
                let (Some(left), Some(right)) = (child(n, "left"), child(n, "right")) else { return self.put(n, E::Unknown) };
                // `module.exports = { f }`, `exports.f = f` export the name
                let exports = self.ts_key(left).is_some_and(|k| k == "module.exports" || k.starts_with("module.exports.") || k.starts_with("exports.")) && self.ts_module_free();
                (self.quiet, self.exporting) = (exports, exports);
                let member = if self.u.lang == Lang::JavaScript { self.ts_prototype_member(left) } else { None };
                if let Some((class, name)) = &member {
                    self.ts_member_value(*class, name.as_deref(), right, n);
                }
                let value = self.ts_expr(right);
                if !self.u.is_module && self.ts_commonjs(left, value, n) {
                    return self.put(n, E::Same(value));
                }
                // `this.done = (x) => …`: the type of the field
                if self.u.lang == Lang::TypeScript && self.ts_key(left).is_some() && matches!(self.u.expr(value).kind, E::Func(_) | E::Object(_) | E::List(_)) {
                    let target = self.ts_quiet(left);
                    self.give_context(value, Context::Given(target));
                }
                let first = self.u.writes.len();
                self.ts_assign_target(left, &Source::Value(None, Some(value)), n.end_byte());
                if let Some((class, name)) = member {
                    let declares = self.ts_declare_member(class, name.as_deref(), value);
                    self.u.writes[first..].iter_mut().for_each(|w| w.declares = declares);
                }
                self.put(n, E::Same(value))
            }
            "augmented_assignment_expression" => {
                let (Some(left), Some(right)) = (child(n, "left"), child(n, "right")) else { return self.put(n, E::Unknown) };
                let value = self.ts_expr(right);
                let logical = child(n, "operator").is_some_and(|o| matches!(o.kind(), "||=" | "??=" | "&&="));
                let source = if logical { Source::Value(None, Some(value)) } else { Source::Opaque };
                if logical {
                    // the name keeps its value or takes the new one
                    self.region(n.start_byte(), BlockKind::Cond, Role::Maybe, |l| l.ts_assign_target(left, &source, n.end_byte()));
                    let before = self.ts_expr(left);
                    return self.put(n, E::Alt(vec![before, value]));
                }
                self.ts_assign_target(left, &source, n.end_byte());
                self.put(n, E::Prim)
            }
            "comment" => self.put(n, E::Unknown),
            kind if kind.starts_with("jsx_") => {
                for k in kids(n) {
                    match k.kind() {
                        "identifier" | "property_identifier" | "jsx_text" | "jsx_namespace_name" | "member_expression" | "string" => {}
                        _ => {
                            self.ts_expr(k);
                        }
                    }
                }
                self.put(n, E::Unknown)
            }
            _ => {
                self.ts_exprs(n);
                self.put(n, E::Unknown)
            }
        }
    }

    /// No scope around binds `module` or `exports`: they are those of the CommonJS module.
    fn ts_module_free(&self) -> bool {
        let mut at = Some(self.scope);
        while let Some(s) = at {
            let sc = &self.u.scopes[s as usize];
            if sc.binds.contains_key("module") || sc.binds.contains_key("exports") {
                return false;
            }
            at = sc.parent;
        }
        !self.u.is_module
    }

    /// `exports`, `module.exports` of the module itself.
    fn ts_is_exports(&self, n: Node) -> bool {
        self.ts_key(n).is_some_and(|k| k == "exports" || k == "module.exports") && self.ts_module_free()
    }

    /// `module.exports = v`, `exports.a = v`. A name takes every value written to it, wherever the
    /// write stands; `module.exports` itself is proved only by one write that always runs.
    fn ts_commonjs(&mut self, left: Node, value: ExprId, n: Node) -> bool {
        let Some(key) = self.ts_key(left) else { return false };
        let named = key.strip_prefix("module.exports.").or_else(|| key.strip_prefix("exports."));
        let whole = key == "module.exports";
        if !whole && key != "exports" && named.is_none_or(|n| n.contains('.')) || !self.ts_module_free() {
            return false;
        }
        self.u.commonjs = true;
        if let E::Func(f) = self.u.expr(value).kind {
            let row = n.start_position().row as u32 + 1;
            self.u.funcs[f as usize].lines = (row, row);
            self.u.funcs[f as usize].name = named.unwrap_or("exports").to_owned();
        }
        if let Some(name) = named {
            let mut given = value;
            while let E::Same(inner) = self.u.expr(given).kind {
                given = inner;
            }
            // `exports.a = exports.b = void 0` announces the names
            if !matches!(self.u.expr(given).kind, E::Null) {
                self.u.exports.entry(name.to_owned()).or_default().push(Export::Value(value));
            }
        } else if whole {
            let mut at = n.parent();
            let certain = loop {
                match at {
                    Some(p) if p.kind() == "program" => break true,
                    Some(p) if matches!(p.kind(), "expression_statement" | "assignment_expression" | "parenthesized_expression" | "variable_declarator" | "lexical_declaration" | "variable_declaration") => at = p.parent(),
                    _ => break false,
                }
            };
            if certain && self.u.whole_export.is_none() {
                self.u.whole_export = Some(value);
            } else {
                self.u.opaque_exports = true;
            }
        }
        true
    }

    /// `Object.defineProperty(exports, 'a', { get })`, `Object.assign(exports, { a })`, `__exportStar(require('./m'), exports)`:
    /// the forms compilers write a re-export with.
    fn ts_reexports(&mut self, callee: &str, args: &[Arg], list: Option<Node>) {
        let nodes = list.map(kids).unwrap_or_default();
        let on_exports = |l: &Self, i: usize| nodes.get(i).is_some_and(|n| l.ts_is_exports(*n));
        let value = |l: &Self, prop: Option<&Prop>| -> Option<Export> {
            match prop? {
                Prop::Value(e) => Some(Export::Value(*e)),
                Prop::Func(f) => match l.u.func(*f).returns[..] {
                    [one] => Some(Export::Value(one)),
                    _ => None,
                },
            }
        };
        match callee.rsplit('.').next().unwrap_or("") {
            "defineProperty" if callee == "Object.defineProperty" && on_exports(self, 0) => {
                let name = nodes.get(1).filter(|k| k.kind() == "string").map(|k| unquote(&self.text(*k)).to_owned());
                let descriptor = args.get(2).map(|a| self.u.expr(a.value).kind.clone());
                self.u.commonjs = true;
                if let (Some(name), Some(E::Object(o))) = (name.filter(|n| n != "__esModule"), descriptor) {
                    let props = &self.u.objects[o as usize].props;
                    let prop = if props.contains_key("get") { props.get("get") } else { props.get("value") };
                    if let Some(e) = value(self, prop) {
                        self.u.exports.entry(name).or_default().push(e);
                    }
                }
            }
            "assign" if callee == "Object.assign" && on_exports(self, 0) => {
                self.u.commonjs = true;
                for a in &args[1..] {
                    match self.u.expr(a.value).kind.clone() {
                        E::Module(module) => self.u.export_stars.push(module),
                        E::Object(o) => {
                            let functions: Vec<(String, FuncId)> = self.u.objects[o as usize].props.iter().filter_map(|(k, p)| if let Prop::Func(f) = p { Some((k.clone(), *f)) } else { None }).collect();
                            let values: Vec<(String, ExprId)> = self.u.objects[o as usize].props.iter().filter_map(|(k, p)| if let Prop::Value(e) = p { Some((k.clone(), *e)) } else { None }).collect();
                            for (name, f) in functions {
                                let e = self.put_at(self.u.expr(a.value).pos as usize, E::Func(f));
                                self.u.exports.entry(name).or_default().push(Export::Value(e));
                            }
                            for (name, e) in values {
                                self.u.exports.entry(name).or_default().push(Export::Value(e));
                            }
                        }
                        _ => {}
                    }
                }
            }
            "__exportStar" | "__export" if !self.u.is_module => {
                if let Some(E::Module(module)) = args.first().map(|a| self.u.expr(a.value).kind.clone()) {
                    self.u.commonjs = true;
                    self.u.export_stars.push(module);
                }
            }
            _ => {}
        }
    }

    fn ts_property(&mut self, id: ObjId, name: String, prop: Prop, n: Node) {
        let object = &mut self.u.objects[id as usize];
        object.at.insert(name.clone(), n.start_byte() as u32);
        object.props.insert(name, prop);
    }

    /// A computed key of an object literal.
    fn ts_computed(&mut self, key: Node, id: ObjId) {
        let inner: Vec<ExprId> = kids(key).into_iter().map(|k| self.ts_expr(k)).collect();
        let key_at = key.start_byte() as u32;
        self.u.objects[id as usize].over.push((key_at, Over::Key(match inner[..] {
            [one] => Some(one),
            _ => None,
        })));
    }

    fn ts_object(&mut self, n: Node, exporting: bool) -> ExprId {
        let id = self.u.objects.len() as ObjId;
        self.u.objects.push(Obj::default());
        // the members of a prototype, a property descriptor
        let own = self.receiver_of.remove(&n.start_byte()).unwrap_or(This::Object(id));
        let of_class = if let This::Class(c, _) = own { Some(c) } else { None };
        for k in kids(n) {
            match k.kind() {
                "pair" => {
                    let (Some(key), Some(value)) = (child(k, "key"), child(k, "value")) else { continue };
                    let computed = key.kind() == "computed_property_name";
                    if computed {
                        self.ts_computed(key, id);
                    }
                    let name = unquote(&self.text(key)).to_owned();
                    if matches!(value.kind(), "function_expression" | "generator_function" | "arrow_function") {
                        let row = k.start_position().row + 1;
                        let this = if value.kind() == "arrow_function" { self.this } else { own };
                        let f = self.ts_function(value, &name, FuncKind::Value, (row, value.start_position().row + 1), None, this);
                        self.u.funcs[f as usize].class = of_class;
                        if !computed {
                            self.ts_property(id, name, Prop::Func(f), k);
                        }
                    } else {
                        self.quiet = exporting;
                        let e = self.ts_expr(value);
                        if !computed {
                            self.ts_property(id, name, Prop::Value(e), k);
                        }
                    }
                    // a symbol is no name
                    if computed && !self.text(key).starts_with("[Symbol.") {
                        self.u.objects[id as usize].open = true;
                    }
                }
                "shorthand_property_identifier" => {
                    self.quiet = exporting;
                    let e = self.ts_expr(k);
                    let name = self.text(k);
                    self.ts_property(id, name, Prop::Value(e), k);
                }
                "method_definition" => {
                    let row = k.start_position().row + 1;
                    let kind = if has_token(k, "get") { FuncKind::Getter } else if has_token(k, "set") { FuncKind::Setter } else { FuncKind::Method };
                    let name = self.ts_member_name(k);
                    let written = name.clone().unwrap_or_default();
                    let f = self.ts_function(k, &written, kind, (row, row), None, own);
                    self.u.funcs[f as usize].class = of_class;
                    match name {
                        Some(name) if kind != FuncKind::Setter => {
                            self.ts_property(id, name, Prop::Func(f), k);
                        }
                        Some(_) => {}
                        None => {
                            self.u.objects[id as usize].open = true;
                            if let Some(key) = child(k, "name") {
                                self.ts_computed(key, id);
                            }
                        }
                    }
                }
                _ => {
                    let e = self.ts_expr(if k.kind() == "spread_element" { kids(k).into_iter().next().unwrap_or(k) } else { k });
                    self.u.objects[id as usize].over.push((k.start_byte() as u32, Over::Spread(e)));
                    self.u.objects[id as usize].open = true;
                }
            }
        }
        self.put(n, E::Object(id))
    }

    fn ts_arguments(&mut self, list: Option<Node>) -> Vec<Arg> {
        let Some(list) = list else { return Vec::new() };
        if list.kind() == "template_string" {
            self.ts_expr(list);
            return Vec::new();
        }
        kids(list).into_iter().filter(|k| k.kind() != "comment").map(|a| {
            let spread = a.kind() == "spread_element";
            Arg { value: self.ts_expr(a), keyword: None, spread }
        }).collect()
    }

    fn ts_call(&mut self, n: Node) -> ExprId {
        let Some(function) = child(n, "function") else { return self.put(n, E::Unknown) };
        let arguments = child(n, "arguments");
        let literal = arguments.map(kids).and_then(|a| match a[..] {
            [one] if one.kind() == "string" => Some(unquote(&self.text(one)).to_owned()),
            _ => None,
        });
        if let Some(module) = literal {
            let kind = match function.kind() {
                "import" => Some(E::Dynamic(module)),
                "identifier" if self.text(function) == "require" => Some(E::Module(module)),
                _ => None,
            };
            if let Some(kind) = kind {
                let e = self.put(n, kind);
                self.site(n, e);
                return e;
            }
        }
        let callee = self.ts_quiet(function);
        let assigned = self.ts_receivers(function, arguments);
        let args = self.ts_arguments(arguments);
        let targs = child(n, "type_arguments").map(kids).unwrap_or_default().into_iter().map(|t| self.ts_type(t)).collect();
        if function.kind() == "member_expression" {
            let (object, method) = (child(function, "object"), child(function, "property").map(|p| self.text(p)).unwrap_or_default());
            if let (Some(key), Some(how)) = (object.and_then(|o| self.ts_key(o)), Self::growth(&method, &args)) {
                let class = self.ts_this_class();
                self.grow(key, class, how);
            }
            // `Object.assign(x, …)`, `Object.defineProperty(x, …)`
            if object.is_some_and(|o| self.text(o) == "Object") {
                let first = self.u.writes.len();
                self.ts_object_writes(&method, &args, arguments, n.end_byte());
                if let Some(class) = assigned {
                    self.ts_declare_all(class, &method, &args, first);
                }
            }
            if object.is_some_and(|o| self.text(o) == "Object") && matches!(method.as_str(), "assign" | "defineProperty" | "defineProperties") {
                if let Some(key) = args.first().and_then(|a| super::eval::key_of(&self.u, a.value)) {
                    let class = self.ts_this_class();
                    self.grow(key, class, Growth::Unknown);
                }
            }
        }
        self.ts_inherits(function, &args, arguments);
        if let Some(name) = self.ts_key(function) {
            self.ts_reexports(&name, &args, arguments);
        }
        let call = self.put(n, E::Call { callee, args: args.clone(), targs });
        self.link_arguments(call, &args);
        self.site(n, call);
        call
    }

    fn ts_object_writes(&mut self, method: &str, args: &[Arg], list: Option<Node>, at: usize) {
        let Some(target) = args.first().map(|a| a.value) else { return };
        match method {
            "defineProperty" => {
                let name = list.map(kids).and_then(|k| k.get(1).copied()).filter(|k| k.kind() == "string").map(|k| unquote(&self.text(k)).to_owned());
                let kind = args.get(2).map_or(B::Opaque, |v| B::Value { ty: None, value: Some(v.value), path: Vec::new() });
                let key = name.is_none().then(|| args.get(1).map(|a| a.value)).flatten();
                self.write_with(target, name.as_deref().unwrap_or(ANY_MEMBER), kind, at, key, true);
            }
            "defineProperties" => self.write_all(target, args.get(1).map(|a| a.value), at, true),
            // `Object.setPrototypeOf(this, C.prototype)` in a constructor restores the prototype of the class
            "setPrototypeOf" if matches!(self.u.expr(target).kind, E::This(_))
                && args.get(1).is_some_and(|a| matches!(&self.u.expr(a.value).kind, E::Attr(_, name) if name == "prototype")) => {}
            "setPrototypeOf" => self.write(target, ANY_MEMBER, B::Opaque, at),
            "assign" => {
                for a in &args[1..] {
                    self.write_all(target, (!a.spread).then_some(a.value), at, false);
                }
            }
            _ => {}
        }
    }

    fn ts_type(&mut self, n: Node) -> TypeId {
        if self.depth > MAX_DEPTH {
            return self.put_type(T::Unknown);
        }
        self.depth += 1;
        let t = self.ts_type_inner(n);
        self.depth -= 1;
        self.put_type(t)
    }

    fn ts_function_type(&mut self, n: Node) -> T {
        let scope = self.new_scope(ScopeKind::Block);
        self.in_scope(scope, |l| {
            l.ts_type_parameters(n, scope);
            let mut params = Vec::new();
            for p in child(n, "parameters").map(kids).unwrap_or_default() {
                if child(p, "pattern").is_some_and(|k| k.kind() == "this") {
                    continue;
                }
                let t = child(p, "type").map(|t| l.ts_type(t)).unwrap_or_else(|| l.put_type(T::Unknown));
                params.push(t);
            }
            let ret = child(n, "return_type").map(|t| l.ts_type(t)).unwrap_or_else(|| l.put_type(T::Unknown));
            T::Func { params, ret }
        })
    }

    /// The type of the values of `[key: string]: T`, `[K in Names]: T`.
    fn ts_record(&mut self, n: Node) -> Option<T> {
        let Some(clause) = kids(n).into_iter().find(|k| k.kind() == "mapped_type_clause") else {
            return child(n, "type").map(|t| T::Rec(self.ts_type(t)));
        };
        let scope = self.new_scope(ScopeKind::Block);
        self.in_scope(scope, |l| {
            let bound = child(clause, "type").map(|t| l.ts_type(t));
            let name = child(clause, "name").map(|k| l.text(k)).unwrap_or_default();
            l.bind_in(scope, &name, B::TypeParam(bound, None), 0, false);
            child(n, "type").map(|t| T::Mapped(name, bound, l.ts_type(t)))
        })
    }

    fn ts_type_inner(&mut self, n: Node) -> T {
        // `import('./m').A.B` has one node or several, by the grammar's version
        if n.kind() != "type_annotation" {
            let written = self.text(n);
            if let Some((module, path)) = written.strip_prefix("import(").and_then(|r| r.split_once(')')) {
                let path = path.trim_start().strip_prefix('.').unwrap_or("");
                let path: Vec<String> = path.split('.').map(|s| s.trim().to_owned()).collect();
                let plain = path.iter().all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$'));
                return if plain { T::Imported(unquote(module.trim()).to_owned(), path) } else { T::Unknown };
            }
        }
        match n.kind() {
            "type_annotation" | "adding_type_annotation" | "omitting_type_annotation" | "opting_type_annotation" | "parenthesized_type" | "readonly_type" | "optional_type" | "default_type" | "constraint" => {
                match kids(n).first() {
                    Some(k) => {
                        let t = self.ts_type(*k);
                        self.u.types[t as usize].clone()
                    }
                    None => T::Unknown,
                }
            }
            "type_identifier" | "nested_type_identifier" | "generic_type" | "identifier" => {
                let (path, args) = self.ts_type_path(n);
                T::Name { path, args, scope: self.scope }
            }
            "array_type" => match kids(n).first() {
                Some(k) => T::List(self.ts_type(*k)),
                None => T::Unknown,
            },
            "tuple_type" => {
                let parts = kids(n).into_iter().map(|k| match child(k, "type") {
                    Some(t) => self.ts_type(t),
                    None => self.ts_type(k),
                }).collect();
                T::Tuple(parts)
            }
            "union_type" => T::Union(kids(n).into_iter().map(|k| self.ts_type(k)).collect()),
            "intersection_type" => T::All(kids(n).into_iter().map(|k| self.ts_type(k)).collect()),
            "function_type" => self.ts_function_type(n),
            "object_type" | "interface_body" => {
                let mut members = HashMap::new();
                for m in kids(n) {
                    let name = child(m, "name").filter(|k| k.kind() != "computed_property_name").map(|k| unquote(&self.text(k)).to_owned());
                    let name = name.or_else(|| (m.kind() == "call_signature").then(|| CALLED.to_owned()));
                    let ty = match m.kind() {
                        "property_signature" => child(m, "type").map(|t| self.ts_type(t)),
                        // a target like the method of an interface, unless it is written twice
                        "method_signature" | "call_signature" if name.as_ref().is_some_and(|n| members.contains_key(n)) => {
                            let t = self.ts_function_type(m);
                            Some(self.put_type(t))
                        }
                        "method_signature" | "call_signature" => {
                            let row = m.start_position().row + 1;
                            let written = name.clone().unwrap_or_default();
                            let f = self.ts_function(m, &written, FuncKind::Signature, (row, row), None, This::Unknown);
                            Some(self.put_type(T::Method(f)))
                        }
                        "index_signature" if members.is_empty() => {
                            if let Some(t) = self.ts_record(m) {
                                return t;
                            }
                            None
                        }
                        _ => None,
                    };
                    if let (Some(name), Some(ty)) = (name, ty) {
                        members.insert(name, ty);
                    }
                }
                T::Object(members)
            }
            "predefined_type" => match self.text(n).as_str() {
                "any" | "unknown" | "object" => T::Any,
                _ => T::Prim,
            },
            "literal_type" => match kids(n).first() {
                Some(k) if matches!(k.kind(), "null" | "undefined") => T::Null,
                Some(k) => self.ts_constant(*k).map_or(T::Prim, T::Literal),
                None => T::Prim,
            },
            // `x is T`, also after `asserts`
            "type_predicate_annotation" | "asserts" | "asserts_annotation" => match kids(n).first() {
                Some(k) if matches!(k.kind(), "type_predicate" | "asserts") => self.ts_type_inner(*k),
                _ => T::Prim,
            },
            "type_predicate" => match (child(n, "name"), child(n, "type")) {
                (Some(name), Some(ty)) => {
                    let ty = self.ts_type(ty);
                    T::Is((self.text(name) != "this").then(|| self.text(name)), ty)
                }
                _ => T::Prim,
            },
            "index_type_query" => match kids(n).first() {
                Some(k) => T::KeyOf(self.ts_type(*k)),
                None => T::Prim,
            },
            "template_literal_type" => T::Prim,
            "this_type" | "this" => T::This(self.this),
            "type_query" => match kids(n).first() {
                Some(k) if matches!(k.kind(), "identifier" | "member_expression") => T::TypeOf(self.ts_quiet(*k)),
                _ => T::Unknown,
            },
            "lookup_type" => {
                let parts = kids(n);
                let [of, key] = parts[..] else { return T::Unknown };
                let (of, key) = (self.ts_type(of), self.ts_type(key));
                match &self.u.types[key as usize] {
                    T::Literal(name) => T::Member(of, name.clone()),
                    _ => T::Index(of, key),
                }
            }
            _ => T::Unknown,
        }
    }
}

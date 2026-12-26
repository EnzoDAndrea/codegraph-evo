// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! what the lowering of Python and of TypeScript/JavaScript share.
use super::flow::{Group, Jump, Part, Role};
use super::ir::*;
use codegraph_parser_api::tree_sitter::Node;
use std::collections::HashMap;

pub(super) struct Lower {
    pub u: Unit,
    pub src: std::rc::Rc<Vec<u8>>,
    pub scope: ScopeId,
    pub block: BlockId,
    pub func: Option<FuncId>,
    pub this: This,
    pub depth: usize,
    /// the next expression is called, written to, decorated with, tested as a class or exported: not a
    /// function used as a value.
    pub quiet: bool,
    /// The next object literal lists the exports of a CommonJS module.
    pub exporting: bool,
    /// The scope with the exported names of a namespace, by the scope of each of its blocks.
    pub namespaces: HashMap<ScopeId, ScopeId>,
    /// Inside `declare …` or a `.d.ts` file, where every name of a namespace is exported.
    pub ambient: bool,
    /// Assignments `x = v` whose scope is found once every declaration is known (TypeScript/JavaScript).
    pub pending: Vec<(ScopeId, BlockId, String, B, u32)>,
    /// The label of the statement that comes next.
    pub label: Option<String>,
    /// JavaScript functions declared in a block outside strict mode: also a variable of the function around (scope of the
    /// block, block, name, function, position).
    pub hoisted: Vec<(ScopeId, BlockId, String, FuncId, u32)>,
    pub strict: bool,
    /// the class of each constructor function and of each `class`, by the first byte of its node.
    pub class_at: HashMap<usize, ClassId>,
    /// The first classes of the file are those of its constructor functions: this many.
    pub made: usize,
    /// What a block declares under a name: nothing, something else, the function or the class at a byte.
    pub declared: HashMap<(usize, String), Option<Option<usize>>>,
    /// Functions assigned to a member of a prototype, by first byte: class, member, first line of the assignment.
    pub members_of: HashMap<usize, (ClassId, String, usize)>,
    /// What `this` is in the functions of an object literal that is no receiver itself, by first byte
    pub receiver_of: HashMap<usize, This>,
}

/// What a condition says, by name path.
pub(super) type Tests = Vec<(String, Check)>;

/// Of two conditions one holds: what both say of the same name.
pub(super) fn either(left: Tests, right: Tests) -> Tests {
    let mut out: Tests = Vec::new();
    for (key, _) in &left {
        if out.iter().any(|(k, _)| k == key) {
            continue;
        }
        let of = |side: &Tests| -> Vec<Check> { side.iter().filter(|(k, _)| k == key).map(|(_, c)| c.clone()).collect() };
        let (a, b) = (of(&left), of(&right));
        if !b.is_empty() {
            out.push((key.clone(), Check::Any(vec![a, b])));
        } else if a.iter().any(unread) {
            out.push((key.clone(), Check::Unread));
        }
    }
    out.extend(right.into_iter().filter(|(k, c)| unread(c) && !left.iter().any(|(l, _)| l == k)));
    out
}

pub(super) fn unread(check: &Check) -> bool {
    match check {
        Check::Unread => true,
        Check::Any(all) => all.iter().flatten().any(unread),
        _ => false,
    }
}

/// What a target of an assignment, a loop or a `with` takes its value from.
#[derive(Clone)]
pub(super) enum Source {
    Opaque,
    Value(Option<TypeId>, Option<ExprId>),
    Iter(ExprId),
    With(ExprId, bool),
    Param(FuncId, usize),
}

pub(super) fn kids<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).filter(|k| !k.is_extra()).collect()
}

pub(super) fn child<'t>(n: Node<'t>, field: &str) -> Option<Node<'t>> {
    n.child_by_field_name(field)
}

pub(super) fn has_token(n: Node, token: &str) -> bool {
    let mut c = n.walk();
    let found = n.children(&mut c).any(|k| k.kind() == token);
    found
}

impl Lower {
    pub fn new(path: &str, lang: Lang, src: Vec<u8>) -> Self {
        let mut u = Unit::new(path, lang);
        u.lines = std::iter::once(0).chain(src.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
        Lower { u, quiet: false, exporting: false, namespaces: HashMap::new(), ambient: path.ends_with(".d.ts"), src: std::rc::Rc::new(src), scope: 0, block: 0, func: None, this: This::Unknown, depth: 0, pending: Vec::new(), label: None, hoisted: Vec::new(), strict: false,
            class_at: HashMap::new(), made: 0, declared: HashMap::new(), members_of: HashMap::new(), receiver_of: HashMap::new() }
    }
    pub fn text(&self, n: Node) -> String {
        self.src.get(n.start_byte()..n.end_byte()).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("").to_owned()
    }
    pub fn put_at(&mut self, pos: usize, kind: E) -> ExprId {
        self.u.exprs.push(Expr { kind, scope: self.scope, block: self.block, pos: pos as u32 });
        (self.u.exprs.len() - 1) as ExprId
    }
    pub fn put(&mut self, n: Node, kind: E) -> ExprId {
        self.put_at(n.start_byte(), kind)
    }
    /// A name or an attribute, read as a value unless `quiet`.
    pub fn put_value(&mut self, n: Node, kind: E, quiet: bool) -> ExprId {
        let e = self.put(n, kind);
        if !quiet {
            self.u.values.push((e, self.func));
        }
        e
    }
    pub fn put_type(&mut self, t: T) -> TypeId {
        self.u.types.push(t);
        (self.u.types.len() - 1) as TypeId
    }
    pub fn new_scope(&mut self, kind: ScopeKind) -> ScopeId {
        self.u.scopes.push(Scope { parent: Some(self.scope), kind, binds: HashMap::new() });
        (self.u.scopes.len() - 1) as ScopeId
    }
    /// Runs `f` with the statements of a region.
    pub fn region<R>(&mut self, at: usize, kind: BlockKind, role: Role, f: impl FnOnce(&mut Self) -> R) -> R {
        let label = if matches!(role, Role::Loop(_) | Role::Labeled | Role::In(_, Part::Loop(_))) { self.label.take() } else { None };
        self.u.blocks.push(Block { parent: Some(self.block), kind, at: at as u32, role, label, main: false });
        let before = std::mem::replace(&mut self.block, (self.u.blocks.len() - 1) as BlockId);
        let out = f(self);
        self.block = before;
        out
    }
    /// A statement with several regions.
    pub fn group(&mut self, group: Group) -> u32 {
        self.u.groups.push(group);
        (self.u.groups.len() - 1) as u32
    }
    pub fn jump(&mut self, n: Node, jump: Jump) {
        self.u.jumps.push((self.block, n.end_byte() as u32, jump));
    }
    pub fn in_scope<R>(&mut self, scope: ScopeId, f: impl FnOnce(&mut Self) -> R) -> R {
        let before = std::mem::replace(&mut self.scope, scope);
        let out = f(self);
        self.scope = before;
        out
    }
    pub fn bind_in(&mut self, scope: ScopeId, name: &str, kind: B, at: usize, foreign: bool) {
        if name.is_empty() {
            return;
        }
        let block = if foreign { 0 } else { self.block };
        self.u.scopes[scope as usize].binds.entry(name.to_owned()).or_default().push(Bind { kind, at: at as u32, block, foreign });
    }
    pub fn bound(&self, scope: ScopeId, name: &str) -> bool {
        self.u.scopes[scope as usize].binds.contains_key(name)
    }
    pub fn source_bind(source: &Source, path: Vec<Sel>) -> B {
        match source {
            Source::Opaque => B::Opaque,
            Source::Value(ty, value) => B::Value { ty: *ty, value: *value, path },
            Source::Iter(value) => B::Iter { value: *value, path },
            Source::With(value, is_async) => B::With { value: *value, path, is_async: *is_async },
            Source::Param(f, i) => B::Param(*f, *i, path),
        }
    }
    pub fn site(&mut self, n: Node, expr: ExprId) {
        let (s, e) = (n.start_position(), n.end_position());
        self.u.sites.push(Site {
            expr,
            start: (s.row as u32 + 1, s.column as u32),
            end: (e.row as u32 + 1, e.column as u32),
            bytes: (n.start_byte() as u32, n.end_byte() as u32),
        });
    }
    /// The nearest scope of a function, class or module (comprehensions and blocks skipped).
    pub fn owner_scope(&self) -> ScopeId {
        let mut s = self.scope;
        while matches!(self.u.scopes[s as usize].kind, ScopeKind::Comp | ScopeKind::Block) {
            match self.u.scopes[s as usize].parent {
                Some(p) => s = p,
                None => break,
            }
        }
        s
    }
    pub fn add_facts(&mut self, tests: &[(String, Check)], from: usize, to: usize) {
        self.add_facts_since(tests, from, from, to);
    }
    pub fn add_facts_since(&mut self, tests: &[(String, Check)], since: usize, from: usize, to: usize) {
        for (key, check) in tests {
            if from < to {
                self.u.facts.entry(key.clone()).or_default().push(Fact { check: check.clone(), since: since as u32, scope: self.scope, from: from as u32, to: to as u32 });
            }
        }
    }
    /// The parameters of functions written as arguments take their types from the call.
    pub fn link_arguments(&mut self, call: ExprId, args: &[Arg]) {
        for (index, arg) in args.iter().enumerate() {
            let mut value = arg.value;
            while let E::Same(inner) = self.u.expr(value).kind {
                value = inner;
            }
            if !arg.spread {
                self.give_context(value, Context::Arg { call, index, keyword: arg.keyword.clone() });
            }
        }
    }
    /// The functions of a value, also inside object and array literals, take the types of their parameters from the place the
    /// value stands at.
    pub fn give_context(&mut self, value: ExprId, context: Context) {
        match self.u.expr(value).kind.clone() {
            E::Same(inner) => self.give_context(inner, context),
            E::Func(f) => {
                let own = &mut self.u.funcs[f as usize].context;
                if matches!(own, Context::None) {
                    *own = context;
                }
            }
            E::Alt(all) => all.into_iter().for_each(|v| self.give_context(v, context.clone())),
            E::Object(o) if self.u.lang != Lang::Python => {
                let outer = std::rc::Rc::new(context);
                let props: Vec<(String, Result<FuncId, ExprId>)> = self.u.objects[o as usize].props.iter()
                    .map(|(name, p)| (name.clone(), match p { Prop::Func(f) => Ok(*f), Prop::Value(e) => Err(*e) })).collect();
                for (name, prop) in props {
                    let inner = Context::Member(outer.clone(), name);
                    match prop {
                        Ok(f) => {
                            let own = &mut self.u.funcs[f as usize].context;
                            if matches!(own, Context::None) {
                                *own = inner;
                            }
                        }
                        Err(e) => self.give_context(e, inner),
                    }
                }
            }
            E::List(items) if self.u.lang != Lang::Python => {
                let outer = std::rc::Rc::new(context);
                items.into_iter().for_each(|v| self.give_context(v, Context::Item(outer.clone())));
            }
            _ => {}
        }
    }
    /// Records that `member` of an object is given a value.
    pub fn write(&mut self, object: ExprId, member: &str, kind: B, at: usize) {
        self.write_with(object, member, kind, at, None, false);
    }
    pub fn write_with(&mut self, object: ExprId, member: &str, kind: B, at: usize, key: Option<ExprId>, descriptor: bool) {
        let index = self.u.writes.len();
        if let Some(key) = super::eval::key_of(&self.u, object) {
            self.u.writes_by_key.entry(format!("{key}.{member}")).or_default().push(index);
        }
        self.u.writes_by_member.entry(member.to_owned()).or_default().push(index);
        let bind = Bind { kind, at: at as u32, block: self.block, foreign: false };
        self.u.writes.push(Write { object, member: member.to_owned(), scope: self.scope, bind, key, descriptor, from: None, declares: false });
    }
    /// `Object.assign(object, from)`: any member of `from`.
    pub fn write_all(&mut self, object: ExprId, from: Option<ExprId>, at: usize, descriptor: bool) {
        self.write_with(object, ANY_MEMBER, B::Opaque, at, None, descriptor);
        if let Some(w) = self.u.writes.last_mut() {
            w.from = from;
        }
    }
    /// The object and the name of an attribute expression.
    pub fn attribute(&self, e: ExprId) -> Option<(ExprId, String)> {
        match &self.u.expr(e).kind {
            E::Attr(object, name) => Some((*object, name.clone())),
            _ => None,
        }
    }
    /// Records what a call or an item assignment puts in the collection `key` names.
    pub fn grow(&mut self, key: String, class: Option<ClassId>, how: Growth) {
        let scope = self.scope;
        self.u.grown.entry(key).or_default().push(Grow { scope, class, how });
    }
    /// The change a method makes to its collection, by name.
    pub fn growth(method: &str, args: &[Arg]) -> Option<Growth> {
        let plain = args.iter().all(|a| !a.spread && a.keyword.is_none());
        Some(match (method, args) {
            ("append" | "add" | "push" | "unshift" | "appendleft", [one]) if plain => Growth::Item(one.value),
            ("insert", [_, value]) if plain => Growth::Item(value.value),
            ("set" | "setdefault", [key, value]) if plain => Growth::Pair(key.value, value.value),
            ("extend" | "extendleft", [one]) if plain => Growth::All(one.value),
            ("append" | "add" | "push" | "unshift" | "appendleft" | "insert" | "set" | "setdefault" | "extend" | "extendleft" | "update" | "splice", _) => Growth::Unknown,
            _ => return None,
        })
    }
    pub fn new_func(&mut self, name: &str, kind: FuncKind, lines: (usize, usize)) -> FuncId {
        self.u.funcs.push(Func {
            name: name.to_owned(),
            lines: (lines.0 as u32, lines.1 as u32),
            kind,
            class: None,
            scope: 0,
            params: Vec::new(),
            tparams: Vec::new(),
            ret: None,
            doc: None,
            is_async: false,
            is_static: false,
            is_class_method: false,
            is_generator: false,
            is_property: false,
            is_context: false,
            replaced: false,
            returns: Vec::new(),
            yields: Vec::new(),
            swallows: false,
            stub: false,
            context: Context::None,
            builds: None,
        });
        (self.u.funcs.len() - 1) as FuncId
    }
}

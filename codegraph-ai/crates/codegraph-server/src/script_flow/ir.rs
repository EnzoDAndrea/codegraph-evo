// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the lowered form of one Python, TypeScript or JavaScript file. Every construct that introduces
//! a name is a [`Bind`] of the scope it really belongs to; a construct the lowering does not know binds
//! [`B::Opaque`], so a name is never looked up past the place that hides it.
use super::flow::{Group, Jump, Order, Role};
use std::collections::HashMap;

pub(crate) type ExprId = u32;
pub(crate) type TypeId = u32;
pub(crate) type ScopeId = u32;
pub(crate) type BlockId = u32;
pub(crate) type FuncId = u32;
pub(crate) type ClassId = u32;
pub(crate) type ObjId = u32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Lang {
    Python,
    TypeScript,
    JavaScript,
}

#[derive(Debug)]
pub(crate) struct Expr {
    pub kind: E,
    pub scope: ScopeId,
    pub block: BlockId,
    pub pos: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct Arg {
    pub value: ExprId,
    pub keyword: Option<String>,
    pub spread: bool,
}

/// What `this` is where it is written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum This {
    Unknown,
    Class(ClassId, bool),
    Object(ObjId),
    Typed(TypeId),
}

#[derive(Debug, Clone)]
pub(crate) enum E {
    Unknown,
    /// A literal of a primitive type.
    Prim,
    /// A plain string.
    Text(String),
    Null,
    Name(String),
    This(This),
    /// `super` (class it is written in, static member).
    Super(ClassId, bool),
    Attr(ExprId, String),
    Call { callee: ExprId, args: Vec<Arg>, targs: Vec<TypeId> },
    New { callee: ExprId, args: Vec<Arg>, targs: Vec<TypeId> },
    /// `a[i]`: the literal index or key when it is one.
    Index(ExprId, Option<Sel>),
    /// `a[i:j]`
    Slice(ExprId),
    List(Vec<ExprId>),
    Tuple(Vec<ExprId>),
    Dict(Vec<(ExprId, ExprId)>),
    /// `*x`, `...x` inside a literal: the elements of `x`.
    Spread(ExprId),
    Object(ObjId),
    /// A comprehension or generator expression.
    Comp { key: Option<ExprId>, value: ExprId, lazy: bool },
    /// One of the values (`a if c else b`, `a or b`, `a ?? b`).
    Alt(Vec<ExprId>),
    /// `a and b` in Python: `a` when it is falsy.
    And(ExprId, ExprId),
    Await(ExprId),
    /// An expression with a written type.
    Cast(TypeId),
    /// An instance of the class (or tuple of classes) an expression names.
    InstOf(ExprId),
    /// The value of a transparent form (parentheses, `x!`, `(n := x)`).
    Same(ExprId),
    Func(FuncId),
    Class(ClassId),
    /// A binary operator of a class: its method (`__add__`), left and right.
    Binary(&'static str, ExprId, ExprId),
    /// `require('./m')`
    Module(String),
    /// `import('./m')`: a promise of the module
    Dynamic(String),
    /// The value `yield` gives back.
    Yield,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Sel {
    /// Position `i` of `n` names; `None` without a fixed length.
    At(usize),
    Key(String),
    /// The names after `...`/`*`: a sequence of the elements.
    Rest,
}

/// A written type.
#[derive(Debug, Clone)]
pub(crate) enum T {
    Unknown,
    /// `any`, `unknown`, `object`: written, and says nothing.
    Any,
    Null,
    Prim,
    /// `a.b.C<…>` and the scope its first segment is looked up from.
    Name { path: Vec<String>, args: Vec<TypeId>, scope: ScopeId },
    List(TypeId),
    Tuple(Vec<TypeId>),
    Union(Vec<TypeId>),
    /// The members must all hold (`A & B`).
    All(Vec<TypeId>),
    Func { params: Vec<TypeId>, ret: TypeId },
    /// `{ a: A; m(): B }`
    Object(HashMap<String, TypeId>),
    This(This),
    /// `typeof x`
    TypeOf(ExprId),
    /// `import('./m').A.B`
    Imported(String, Vec<String>),
    /// `T['k']`
    Member(TypeId, String),
    /// `T[K]` with a key that is no single name.
    Index(TypeId, TypeId),
    /// `'a'` as a type.
    Literal(String),
    /// `keyof T`
    KeyOf(TypeId),
    /// `{ [key: string]: T }`
    Rec(TypeId),
    /// `{ [K in Names]: T }`
    Mapped(String, Option<TypeId>, TypeId),
    /// `{ m(): A }`: the method an object type declares.
    Method(FuncId),
    /// `x is T`, `this is T`: the parameter tested (`None` for `this`) and its type where the call gives true
    Is(Option<String>, TypeId),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ScopeKind {
    Module,
    Class(ClassId),
    Func(FuncId),
    Block,
    /// The body of a comprehension.
    Comp,
}

#[derive(Debug)]
pub(crate) struct Scope {
    pub parent: Option<ScopeId>,
    pub kind: ScopeKind,
    pub binds: HashMap<String, Vec<Bind>>,
}

/// A region of statements; `Cond` may not run, `Loop` may run again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum BlockKind {
    Plain,
    Cond,
    Loop,
    Func,
}

#[derive(Debug)]
pub(crate) struct Block {
    pub parent: Option<BlockId>,
    pub kind: BlockKind,
    /// Where it runs among the statements around it.
    pub at: u32,
    pub role: Role,
    pub label: Option<String>,
    /// The body of `if __name__ == "__main__":`.
    pub main: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Bind {
    pub kind: B,
    /// Where the binding takes effect.
    pub at: u32,
    pub block: BlockId,
    /// Written by another function than the one that owns the name.
    pub foreign: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum B {
    Opaque,
    Param(FuncId, usize, Vec<Sel>),
    /// `x: T = value`, `(a, b) = value` with the path to the name.
    Value { ty: Option<TypeId>, value: Option<ExprId>, path: Vec<Sel> },
    /// `for x in value`
    Iter { value: ExprId, path: Vec<Sel> },
    /// `with value as x`
    With { value: ExprId, path: Vec<Sel>, is_async: bool },
    /// `import m` / `from m import name`; `whole` for `import * as x`, `import a.b` (binds `a`).
    Import { module: String, name: Option<String> },
    Func(FuncId),
    Class(ClassId),
    /// `type A<P> = T`; `scope` is the one of its parameters.
    Alias { ty: TypeId, params: Vec<String>, scope: ScopeId },
    /// Its bound and its default.
    TypeParam(Option<TypeId>, Option<TypeId>),
    /// `namespace N { … }`: the scope with its exported names.
    Namespace(ScopeId),
    /// `import X = A.B`
    Same(ExprId),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Star {
    No,
    Args,
    Kwargs,
}

#[derive(Debug, Clone)]
pub(crate) struct Param {
    pub name: String,
    pub ty: Option<TypeId>,
    pub default: Option<ExprId>,
    pub star: Star,
    pub optional: bool,
    pub keyword_only: bool,
    /// The type a JSDoc comment gives.
    pub doc: Option<TypeId>,
}

/// Where a function written as a value stands: its parameters may take their types from there.
#[derive(Debug, Clone)]
pub(crate) enum Context {
    None,
    /// Argument of a call, by position or keyword.
    Arg { call: ExprId, index: usize, keyword: Option<String> },
    /// The value of a declaration with a written type.
    Typed(TypeId),
    /// Returned by a function with this written result; an `async` one gives a promise of it.
    Returned(TypeId, bool),
    /// Given to this variable or field.
    Given(ExprId),
    /// The member of an object literal that stands there.
    Member(std::rc::Rc<Context>, String),
    /// An element of an array literal that stands there.
    Item(std::rc::Rc<Context>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum FuncKind {
    Plain,
    /// `lambda`, an arrow function or a function expression.
    Value,
    Method,
    Getter,
    Setter,
    Constructor,
    /// A header without a body (interface member, overload, abstract method).
    Signature,
}

#[derive(Debug)]
pub(crate) struct Func {
    pub name: String,
    /// First and last line the definition may be registered at (decorators and `export` to the name), 1-based.
    pub lines: (u32, u32),
    pub kind: FuncKind,
    pub class: Option<ClassId>,
    pub scope: ScopeId,
    pub params: Vec<Param>,
    pub tparams: Vec<String>,
    pub ret: Option<TypeId>,
    /// The result a JSDoc comment gives.
    pub doc: Option<TypeId>,
    pub is_async: bool,
    pub is_static: bool,
    pub is_class_method: bool,
    pub is_generator: bool,
    /// `@property`, a getter.
    pub is_property: bool,
    /// `@contextmanager`
    pub is_context: bool,
    /// Decorated by something that may replace the function.
    pub replaced: bool,
    pub returns: Vec<ExprId>,
    pub yields: Vec<ExprId>,
    /// `__exit__` that may swallow the exception; a `@contextmanager` that catches one where it yields.
    pub swallows: bool,
    /// The body only raises or is empty: nothing is known about the result.
    pub stub: bool,
    pub context: Context,
    /// The class `new f()` makes, for a function whose prototype the file writes.
    pub builds: Option<ClassId>,
}

#[derive(Debug, Clone)]
pub(crate) struct Field {
    pub ty: Option<TypeId>,
    pub value: Option<ExprId>,
    pub path: Vec<Sel>,
    pub is_static: bool,
    /// Assigned in a method (`self.x = …`), not declared by the class.
    pub assigned: bool,
    /// The function that assigns it, and where.
    pub func: Option<FuncId>,
    pub at: u32,
    pub block: BlockId,
}

#[derive(Debug)]
pub(crate) struct Class {
    pub name: String,
    pub lines: (u32, u32),
    pub scope: ScopeId,
    pub interface: bool,
    pub tparams: Vec<String>,
    /// Bases with their written type arguments.
    pub bases: Vec<(ExprId, Vec<TypeId>)>,
    /// The types a TypeScript interface extends.
    pub base_types: Vec<TypeId>,
    /// The bases have a form that is not read (a call, `**kw`), or a metaclass.
    pub open_bases: bool,
    pub methods: HashMap<String, Vec<FuncId>>,
    pub fields: HashMap<String, Vec<Field>>,
    /// The constructor function, for a class written as a function and its prototype.
    pub maker: Option<FuncId>,
}

#[derive(Debug)]
pub(crate) enum Prop {
    Func(FuncId),
    Value(ExprId),
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Over {
    /// `...value`
    Spread(ExprId),
    /// `[key]: value`; the key is not read when it has another form.
    Key(Option<ExprId>),
}

#[derive(Debug, Default)]
pub(crate) struct Obj {
    pub props: HashMap<String, Prop>,
    /// Where each of them is written.
    pub at: HashMap<String, u32>,
    /// Spreads and computed keys: what they bring replaces a property written before.
    pub over: Vec<(u32, Over)>,
    /// A spread or a computed key: a missing name proves nothing.
    pub open: bool,
    /// The variable the literal is given to.
    pub name: Option<String>,
}

/// What a condition says of the class of a name.
#[derive(Debug, Clone)]
pub(crate) enum Check {
    /// It is (or is not) an instance of one of the classes these expressions name.
    Is(Vec<ExprId>, bool),
    /// The call of this function on the name gave true (or false): as the receiver (`None`) or as the argument at that place.
    Guard(ExprId, Option<usize>, bool),
    /// A member of the name is (or is not) this constant: `x.kind === 'a'`.
    Field(String, String, bool),
    /// One of the lists holds.
    Any(Vec<Vec<Check>>),
    /// The object has (or has not) a member of that name: `'a' in x`.
    Has(String, bool),
    /// `typeof` of the name is (or is not) this word.
    Typeof(String, bool),
    /// The condition is about the name in a way that is not read.
    Unread,
}

/// A type test in force in a range of the source.
#[derive(Debug)]
pub(crate) struct Fact {
    pub check: Check,
    /// An assignment of the name after this place ends the fact.
    pub since: u32,
    pub scope: ScopeId,
    pub from: u32,
    pub to: u32,
}

#[derive(Debug, Clone)]
pub(crate) enum Export {
    Local(String),
    From(String, String),
    /// `export * as ns from`
    Module(String),
    Value(ExprId),
}

/// The member a write with a computed name may be.
pub(crate) const ANY_MEMBER: &str = "*";

#[derive(Debug)]
pub(crate) struct Write {
    pub object: ExprId,
    pub member: String,
    pub scope: ScopeId,
    pub bind: Bind,
    /// `x[key] = v`: the key, which may be a symbol.
    pub key: Option<ExprId>,
    /// The value is a property descriptor (`Object.defineProperty`).
    pub descriptor: bool,
    /// The object the members are copied from (`Object.assign`, `Object.defineProperties`).
    pub from: Option<ExprId>,
    /// The write is the declaration of a member of the class.
    pub declares: bool,
}

#[derive(Debug)]
pub(crate) struct StarImport {
    pub module: String,
    pub at: u32,
    pub block: BlockId,
}

#[derive(Debug)]
pub(crate) struct Grow {
    pub scope: ScopeId,
    /// The class of the method the code is in, for `self.x`/`this.x`.
    pub class: Option<ClassId>,
    pub how: Growth,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Growth {
    Item(ExprId),
    Pair(ExprId, ExprId),
    /// The elements of another collection.
    All(ExprId),
    Unknown,
}

/// A call as written, for the lookup of an open site.
#[derive(Debug)]
pub(crate) struct Site {
    pub expr: ExprId,
    pub start: (u32, u32),
    pub end: (u32, u32),
    pub bytes: (u32, u32),
}

#[derive(Debug)]
pub(crate) struct Unit {
    /// Distinguishes the loads of one file.
    pub id: u32,
    pub path: String,
    pub lang: Lang,
    pub exprs: Vec<Expr>,
    pub types: Vec<T>,
    pub scopes: Vec<Scope>,
    pub blocks: Vec<Block>,
    /// The statements with several regions (`if`, `try`, …).
    pub groups: Vec<Group>,
    /// `return`, `raise`, `break`, `continue`
    pub jumps: Vec<(BlockId, u32, Jump)>,
    pub order: Order,
    pub funcs: Vec<Func>,
    pub classes: Vec<Class>,
    pub objects: Vec<Obj>,
    pub facts: HashMap<String, Vec<Fact>>,
    /// Attribute writes `a.b = …`, `setattr(a, "b", …)`, `Object.assign(a, …)`.
    pub writes: Vec<Write>,
    /// Their positions by the text `a.b` and by member name.
    pub writes_by_key: HashMap<String, Vec<usize>>,
    pub writes_by_member: HashMap<String, Vec<usize>>,
    /// The assignments of a declared TypeScript or JavaScript name, by its scope: where, and the scope they stand in.
    pub assignments: HashMap<(ScopeId, String), Vec<(u32, ScopeId)>>,
    /// `x.append(v)`, `x.push(v)`, `x[i] = v` by text of `x`: what a collection written empty holds.
    pub grown: HashMap<String, Vec<Grow>>,
    /// Python assignments whose value is written like a type (`Item = Optional[Node]`).
    pub alias_types: HashMap<ExprId, TypeId>,
    pub sites: Vec<Site>,
    /// names and attributes read as values, not called there, with the function they stand in.
    pub values: Vec<(ExprId, Option<FuncId>)>,
    /// First byte of every line.
    pub lines: Vec<u32>,
    /// `from m import *`, in order.
    pub stars: Vec<StarImport>,
    /// `__all__` written once as a list of strings.
    pub all_names: Option<Vec<String>>,
    /// `import a.b` (dotted modules without alias)
    pub submodules: Vec<String>,
    pub exports: HashMap<String, Vec<Export>>,
    /// `export * from m`
    pub export_stars: Vec<String>,
    /// `module.exports = value`
    pub whole_export: Option<ExprId>,
    /// CommonJS writes that are not read: nothing is proved about the exports.
    pub opaque_exports: bool,
    /// The file writes CommonJS exports: `exports` and `module` are its own.
    pub commonjs: bool,
    /// The file has `import`/`export` (or is CommonJS): an unbound name is a global of the platform.
    pub is_module: bool,
}

impl Unit {
    pub fn new(path: &str, lang: Lang) -> Self {
        Unit {
            id: 0,
            path: path.to_owned(),
            lang,
            exprs: Vec::new(),
            types: Vec::new(),
            scopes: vec![Scope { parent: None, kind: ScopeKind::Module, binds: HashMap::new() }],
            blocks: vec![Block { parent: None, kind: BlockKind::Func, at: 0, role: Role::Frame, label: None, main: false }],
            groups: Vec::new(),
            jumps: Vec::new(),
            order: Order::default(),
            funcs: Vec::new(),
            classes: Vec::new(),
            objects: Vec::new(),
            facts: HashMap::new(),
            writes: Vec::new(),
            writes_by_key: HashMap::new(),
            writes_by_member: HashMap::new(),
            assignments: HashMap::new(),
            grown: HashMap::new(),
            alias_types: HashMap::new(),
            sites: Vec::new(),
            values: Vec::new(),
            lines: Vec::new(),
            stars: Vec::new(),
            all_names: None,
            submodules: Vec::new(),
            exports: HashMap::new(),
            export_stars: Vec::new(),
            whole_export: None,
            opaque_exports: false,
            commonjs: false,
            is_module: false,
        }
    }
    /// The 1-based line and 0-based byte column of a position.
    pub fn place(&self, pos: u32) -> (u32, u32) {
        let line = self.lines.partition_point(|start| *start <= pos).max(1);
        (line as u32, pos - self.lines.get(line - 1).copied().unwrap_or(0))
    }
    pub fn expr(&self, e: ExprId) -> &Expr {
        &self.exprs[e as usize]
    }
    pub fn func(&self, f: FuncId) -> &Func {
        &self.funcs[f as usize]
    }
    pub fn class(&self, c: ClassId) -> &Class {
        &self.classes[c as usize]
    }
    /// The block runs only when the file is the program.
    pub fn in_main(&self, mut b: BlockId) -> bool {
        loop {
            let block = &self.blocks[b as usize];
            if block.main {
                return true;
            }
            match block.parent {
                Some(p) => b = p,
                None => return false,
            }
        }
    }
    /// The function whose body a block belongs to is the nearest `Func` block.
    pub fn frame(&self, mut b: BlockId) -> BlockId {
        while self.blocks[b as usize].kind != BlockKind::Func {
            match self.blocks[b as usize].parent {
                Some(p) => b = p,
                None => return b,
            }
        }
        b
    }
    /// The scope is the other one or stands inside it.
    pub fn scope_within(&self, scope: ScopeId, outer: ScopeId) -> bool {
        let mut at = Some(scope);
        while let Some(s) = at {
            if s == outer {
                return true;
            }
            at = self.scopes[s as usize].parent;
        }
        false
    }
    pub fn within(&self, mut b: BlockId, outer: BlockId) -> bool {
        loop {
            if b == outer {
                return true;
            }
            match self.blocks[b as usize].parent {
                Some(p) => b = p,
                None => return false,
            }
        }
    }
}

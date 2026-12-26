// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! contexts, includes,
//! definitions, module tables, openness and call sites of one Julia file, read from the
//! JuliaSyntax tree (`syntax::tree`). The cross-file part (module instances, bindings,
//! methods) is in the server's `julia_bindings`, which reads this model back from the
//! file node.

use crate::syntax::kinds::*;
// The glob above brings kinds named like prelude items; these keep the std meaning.
use std::option::Option::None;
use std::string::String;
use crate::syntax::parser::parse_all;
use crate::syntax::tree::Tree;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::rc::Rc;

const TRANSPARENT: &[&str] = &[
    "@inline", "@noinline", "@propagate_inbounds", "@nospecializeinfer", "@constprop", "@assume_effects", "@generated",
    "@nospecialize", "@specialize", "@doc", "@kwdef", "@nospecs", "@static", "@fastmath", "@inbounds",
];
const CODE: &[&str] = &[
    "@assert", "@show", "@time", "@timev", "@timed", "@elapsed", "@allocated", "@allocations", "@info", "@warn", "@error",
    "@debug", "@logmsg", "@inferred", "@views", "@view", "@boundscheck", "@simd", "@atomic", "@atomicswap",
    "@atomicreplace", "@something", "@invokelatest", "@lock", "@preserve", "@sync", "@sprintf", "@printf", "@invoke", "@.",
];
const VALUE: &[&str] = &[
    "@__MODULE__", "@__DIR__", "@__FILE__", "@__LINE__", "@__FUNCTION__", "@isdefined", "@which", "@code_typed",
    "@code_lowered", "@code_llvm", "@code_native", "@code_warntype", "@macroexpand", "@macroexpand1", "@lower",
    "@NamedTuple", "@UnionAll", "@cfunction", "@ccall", "@latestworld", "@label", "@goto", "@locals",
    // module-level compiler settings (`Base.Experimental`); they define and evaluate nothing
    "@optlevel", "@compiler_options", "@max_methods",
];
const CODE_SCOPE: &[&str] = &["@testset", "@async", "@spawn", "@threads", "@task"];
const NAME_ORIG: &[&str] =
    &["Identifier", "abstract", "as", "doc", "export", "import", "mutable", "outer", "primitive", "public", "type", "var", "isa", "in"];
const SPECIAL_FORMS: &[&str] = &["ccall", "cglobal", "new"];

fn is_value_macro(m: Option<&str>) -> bool {
    m.is_some_and(|m| VALUE.contains(&m) || m.ends_with("_str") || m.ends_with("_cmd"))
}

fn is_code_macro(m: Option<&str>) -> bool {
    m.is_some_and(|m| CODE.contains(&m) || CODE_SCOPE.contains(&m) || m.starts_with("@test"))
}

fn is_kw_parent(k: K) -> bool {
    matches!(k, Call | Dotcall | Curly | Tuple | Parameters | Ref | Vect | Braces)
}

fn is_scope(k: K) -> bool {
    matches!(k, Function | Arrow | Do | Let | For | While | Try | Generator | Macro | Struct | Quote | Module)
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub struct MPath {
    pub dots: usize,
    pub names: Vec<String>,
}

/// Module expression of an include/eval, or the target of an opaque definition:
/// `"current"`, `"dynamic"`, a path, or `{"name": f}` (any function named `f`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum Target {
    Word(String),
    Path(MPath),
    Name { name: String },
}

impl Target {
    fn current() -> Self {
        Target::Word("current".into())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Context {
    pub parent: Option<usize>,
    pub name: Option<String>,
    pub bare: bool,
    pub start: usize,
    pub end: usize,
    pub line: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Def {
    pub ctx: usize,
    pub kind: String,
    pub name: Option<String>,
    pub qual: Option<Vec<String>>,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tkind: Option<String>,
    /// macro paths written on the definition, outermost first.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub annotations: Vec<Vec<String>>,
    /// indexes of the `macro` opaques of the unknown macros wrapping the definition.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub wrappers: Vec<usize>,
    /// a macro whose expansion is its only argument unchanged.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub transparent: bool,
    /// the positional parameters of a method, for the choice among the methods of a function
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub params: Option<Vec<Param>>,
    /// the written result type, or the call a one-expression method returns
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub returns: Option<Arg>,
    /// `const D = A.B`: the path on the right
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub alias: Option<Vec<String>>,
    /// the type after `<:` of a type declaration (`[]`: not a plain name)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub supertype: Option<Vec<String>>,
}

/// a positional parameter; `ty`: its type, `None` when it accepts any value, `[]` when it is no
/// plain name.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Param {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ty: Option<Vec<String>>,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub optional: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub splat: bool,
}

/// what the source says about the type of a value.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Arg {
    /// a literal: the name of its type
    Literal(String),
    /// the result of a call
    Call(Vec<String>),
    /// a value declared of a type
    Typed(Vec<String>),
    Any,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ImportName {
    pub path: Vec<String>,
    pub alias: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Import {
    pub ctx: usize,
    pub kind: String,
    pub module: MPath,
    pub names: Option<Vec<ImportName>>,
    pub alias: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Export {
    pub ctx: usize,
    pub names: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Include {
    pub ctx: usize,
    pub path: String,
    pub into: Target,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Opaque {
    pub ctx: usize,
    pub reason: String,
    pub target: Target,
    /// the path of the unknown macro whose only argument is a definition.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub wrapper: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Site {
    pub ctx: usize,
    pub caller: Option<usize>,
    pub callee: Vec<String>,
    pub kind: String,
    pub scope: String,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    /// the positional arguments (`None`: a splat)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub args: Option<Vec<Arg>>,
    /// the macros the call is an argument of: it runs when each returns its argument unchanged
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub via: Vec<Vec<String>>,
    /// the function of an enclosing function the name is bound to
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub local_def: Option<usize>,
    /// the function is named, not called
    #[serde(skip)]
    pub value: bool,
    /// the scope that binds a local callee
    #[serde(skip)]
    pub local_scope: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Model {
    pub contexts: Vec<Context>,
    pub defs: Vec<Def>,
    pub imports: Vec<Import>,
    pub exports: Vec<Export>,
    pub includes: Vec<Include>,
    pub opaque: Vec<Opaque>,
    pub sites: Vec<Site>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Module-level statements.
    Global,
    /// Local scopes at module level (`let`, `for`, …).
    LocalMl,
    /// Function bodies.
    None,
    Quote,
}

struct ScopeNode {
    locals: HashSet<String>,
    globals: HashSet<String>,
    parent: Option<Rc<ScopeNode>>,
    /// what is known of the locals bound once in a function
    types: std::collections::HashMap<String, Arg>,
}

#[derive(Clone)]
struct Env {
    ctx: usize,
    caller: Option<usize>,
    scopes: Option<Rc<ScopeNode>>,
    mode: Mode,
    interp: Option<Rc<Env>>,
}

impl Env {
    fn with(&self, caller: Option<usize>, scope: Option<(HashSet<String>, HashSet<String>)>, mode: Option<Mode>) -> Env {
        let scopes = match scope {
            Some((locals, globals)) => Some(Rc::new(ScopeNode { locals, globals, parent: self.scopes.clone(), types: Default::default() })),
            None => self.scopes.clone(),
        };
        Env { ctx: self.ctx, caller: caller.or(self.caller), scopes, mode: mode.unwrap_or(self.mode), interp: self.interp.clone() }
    }
}

fn is_module_level(mode: Mode) -> bool {
    matches!(mode, Mode::Global | Mode::LocalMl)
}

enum DefTarget {
    Name(Vec<String>),
    Callable,
    Opaque(Target),
    Anon,
}

struct Builder<'a> {
    t: &'a Tree,
    src: &'a [u8],
    newlines: Vec<usize>,
    m: Model,
    include_aliases: Vec<((usize, String), Target)>,
    alias_calls: Vec<(usize, String, String)>,
    static_includes: HashSet<usize>,
    /// the macros around the expression being read
    via: Vec<Vec<String>>,
    /// (scope, name, definition, outermost function) of the functions defined in a function
    local_functions: Vec<(usize, String, usize, usize)>,
    /// the scopes above, alive so that their addresses stay their own
    kept: Vec<Rc<ScopeNode>>,
    /// the outermost function being read
    outer: Option<usize>,
}

/// Parse and model one file.
pub fn analyze(source: &str) -> Model {
    let (green, _) = parse_all(source);
    let tree = Tree::build(&green);
    model_of(&tree, source.as_bytes())
}

pub fn model_of(tree: &Tree, src: &[u8]) -> Model {
    let mut b = Builder {
        t: tree,
        src,
        newlines: src.iter().enumerate().filter(|(_, c)| **c == b'\n').map(|(i, _)| i).collect(),
        m: Model::default(),
        include_aliases: Vec::new(),
        alias_calls: Vec::new(),
        static_includes: HashSet::new(),
        via: Vec::new(),
        local_functions: Vec::new(),
        kept: Vec::new(),
        outer: None,
    };
    b.m.contexts.push(Context { parent: None, name: None, bare: false, start: 0, end: src.len(), line: 1 });
    if let Some(root) = tree.root {
        let env = Env { ctx: 0, caller: None, scopes: None, mode: Mode::Global, interp: None };
        let kids = tree.children(root).to_vec();
        b.stmts(&kids, &env);
    }
    let calls = std::mem::take(&mut b.alias_calls);
    for (ctx, name, lit) in calls {
        if let Some((_, into)) = b.include_aliases.iter().find(|((c, n), _)| *c == ctx && *n == name) {
            b.m.includes.push(Include { ctx, path: lit, into: into.clone() });
        }
    }
    b.bind_local_functions();
    b.m
}

impl<'a> Builder<'a> {
    // --- tree access --------------------------------------------------------------------
    fn kind(&self, n: usize) -> K {
        self.t.kind(n)
    }
    fn kids(&self, n: usize) -> Vec<usize> {
        self.t.children(n).to_vec()
    }
    fn child(&self, n: usize, i: usize) -> Option<usize> {
        self.t.child(n, i)
    }
    fn nkids(&self, n: usize) -> usize {
        self.t.children(n).len()
    }
    fn terminal(&self, n: usize) -> bool {
        self.t.node(n).terminal
    }
    fn flags(&self, n: usize) -> u16 {
        self.t.node(n).flags
    }
    fn call_kind(&self, n: usize) -> u16 {
        (self.flags(n) >> 3) & 3
    }
    fn text(&self, n: usize) -> String {
        let node = self.t.node(n);
        String::from_utf8_lossy(&self.src[node.start..node.end]).into_owned()
    }
    fn line(&self, byte: usize) -> usize {
        self.newlines.partition_point(|&p| p < byte) + 1
    }

    // --- names --------------------------------------------------------------------------
    fn name_of(&self, n: usize) -> Option<String> {
        let node = self.t.node(n);
        if node.kind == Identifier && node.terminal && NAME_ORIG.contains(&node.orig.name()) {
            return Some(self.text(n));
        }
        if node.kind == Var && node.children.len() == 1 {
            return Some(self.text(node.children[0]));
        }
        None
    }

    fn path_of(&self, n: usize) -> Option<Vec<String>> {
        if let Some(nm) = self.name_of(n) {
            return Some(vec![nm]);
        }
        if self.kind(n) == Dot && self.nkids(n) == 2 {
            let mut left = self.path_of(self.child(n, 0).unwrap())?;
            let right = self.name_of(self.child(n, 1).unwrap())?;
            left.push(right);
            return Some(left);
        }
        None
    }

    fn string_literal(&self, n: usize) -> Option<String> {
        if self.kind(n) == StringN && self.flags(n) & 512 == 0 && self.nkids(n) > 0 && self.kids(n).iter().all(|&c| self.kind(c) == K::String) {
            return Some(self.kids(n).iter().map(|&c| self.text(c)).collect());
        }
        None
    }

    fn macro_path(&self, n: usize) -> Option<Vec<String>> {
        let h = self.child(n, 0)?;
        match self.kind(h) {
            StrMacroName => return Some(vec![format!("@{}_str", self.text(h))]),
            CmdMacroName => return Some(vec![format!("@{}_cmd", self.text(h))]),
            MacroName if self.nkids(h) == 1 => {
                let mut p = self.path_of(self.child(h, 0).unwrap())?;
                let last = p.pop().unwrap();
                p.push(format!("@{last}"));
                return Some(p);
            }
            Dot if self.nkids(h) == 2 => {
                let r = self.child(h, 1).unwrap();
                if self.kind(r) == MacroName && self.nkids(r) == 1 {
                    let mut left = self.path_of(self.child(h, 0).unwrap())?;
                    let right = self.name_of(self.child(r, 0).unwrap())?;
                    left.push(format!("@{right}"));
                    return Some(left);
                }
            }
            _ => {}
        }
        None
    }

    /// the names `n` assigns when it is `x = e` (or a block of them) whose right sides hold
    /// no interpolation, definition, macro, import or `eval`/`include` call; None otherwise.
    fn plain_assignments(&self, n: usize) -> Option<Vec<String>> {
        let statements = if matches!(self.kind(n), Block | Toplevel) { self.kids(n) } else { vec![n] };
        let mut names = Vec::new();
        for st in statements {
            if self.kind(st) != Eq || self.nkids(st) != 2 {
                return None;
            }
            let (left, right) = (self.child(st, 0)?, self.child(st, 1)?);
            if self.kind(left) != Identifier || !self.plain(right) {
                return None;
            }
            names.push(self.text(left));
        }
        (!names.is_empty()).then_some(names)
    }

    fn plain(&self, n: usize) -> bool {
        const OPENING: &[&str] = &["eval", "include", "include_string", "Core.eval", "Base.eval", "Base.include", "invokelatest"];
        match self.kind(n) {
            Dollar | Function | Macro | Struct | Quote | Macrocall | Module | Baremodule | Import | Using | Export | Public
            | Abstract | Primitive | Const | Global | Eq | Do => false,
            Call if self.child(n, 0).is_some_and(|c| OPENING.contains(&self.text(c).as_str())) => false,
            _ => self.kids(n).into_iter().all(|k| self.plain(k)),
        }
    }

    fn module_expr(&self, n: usize) -> Option<Target> {
        if let Some(p) = self.path_of(n) {
            return Some(Target::Path(MPath { dots: 0, names: p }));
        }
        if self.kind(n) == Macrocall && self.nkids(n) == 1 && self.macro_path(n) == Some(vec!["@__MODULE__".to_string()]) {
            return Some(Target::current());
        }
        None
    }

    // --- signatures ---------------------------------------------------------------------
    /// -> (head, where parameter nodes, return type nodes)
    fn unwrap_sig(&self, mut sig: usize) -> (usize, Vec<usize>, Vec<usize>) {
        let (mut wheres, mut rets) = (Vec::new(), Vec::new());
        loop {
            if self.kind(sig) == Where && self.nkids(sig) > 0 {
                wheres.extend(self.kids(sig).into_iter().skip(1));
                sig = self.child(sig, 0).unwrap();
            } else if self.kind(sig) == DoubleColon && self.call_kind(sig) == 1 && self.nkids(sig) == 2 {
                rets.push(self.child(sig, 1).unwrap());
                sig = self.child(sig, 0).unwrap();
            } else {
                return (sig, wheres, rets);
            }
        }
    }

    fn call_parts(&self, head: usize) -> (Option<usize>, Vec<usize>) {
        let k = self.call_kind(head);
        let kids = self.kids(head);
        if k == 1 && kids.len() >= 2 {
            let mut args = vec![kids[0]];
            args.extend(&kids[2..]);
            return (Some(kids[1]), args);
        }
        if k == 2 && !kids.is_empty() {
            return (Some(kids[0]), kids[1..].to_vec());
        }
        if k == 3 && !kids.is_empty() {
            return (Some(*kids.last().unwrap()), kids[..kids.len() - 1].to_vec());
        }
        if kids.is_empty() {
            (None, Vec::new())
        } else {
            (Some(kids[0]), kids[1..].to_vec())
        }
    }

    fn def_target(&self, head: usize) -> DefTarget {
        let mut callee = match self.kind(head) {
            Call => match self.call_parts(head).0 {
                Some(c) => c,
                None => return DefTarget::Anon,
            },
            Identifier | Var | Dot | Dollar => head,
            _ => return DefTarget::Anon,
        };
        if self.kind(callee) == Curly && self.nkids(callee) > 0 {
            callee = self.child(callee, 0).unwrap();
        }
        let k = self.kind(callee);
        if k == Identifier && self.terminal(callee) {
            return DefTarget::Name(vec![self.text(callee)]);
        }
        if k == Var && self.nkids(callee) == 1 {
            return DefTarget::Name(vec![self.text(self.child(callee, 0).unwrap())]);
        }
        if k == Dot && self.nkids(callee) == 2 {
            let (left, right) = (self.child(callee, 0).unwrap(), self.child(callee, 1).unwrap());
            let lp = self.path_of(left);
            let rn = if self.kind(right) == Quote && self.nkids(right) == 1 && self.kind(self.child(right, 0).unwrap()) == Identifier {
                Some(self.text(self.child(right, 0).unwrap()))
            } else {
                self.name_of(right)
            };
            return match (lp, rn) {
                (Some(mut lp), Some(rn)) => {
                    lp.push(rn);
                    DefTarget::Name(lp)
                }
                (Some(lp), None) => DefTarget::Opaque(Target::Path(MPath { dots: 0, names: lp })),
                (None, Some(rn)) => DefTarget::Opaque(Target::Name { name: rn }),
                (None, None) => DefTarget::Opaque(Target::Word("dynamic".into())),
            };
        }
        if k == Dollar {
            return DefTarget::Opaque(Target::current());
        }
        if k == Parens || (k == DoubleColon && self.call_kind(callee) == 2) {
            return DefTarget::Callable;
        }
        DefTarget::Anon
    }

    fn param_names(&self, n: usize, out: &mut HashSet<String>) {
        if let Some(nm) = self.name_of(n) {
            out.insert(nm);
            return;
        }
        match self.kind(n) {
            DoubleColon => {
                if self.call_kind(n) == 1 && self.nkids(n) > 0 {
                    self.param_names(self.child(n, 0).unwrap(), out);
                }
            }
            Eq => {
                if self.nkids(n) > 0 {
                    self.param_names(self.child(n, 0).unwrap(), out);
                }
            }
            Splat | Tuple | Parameters | Parens => {
                for c in self.kids(n) {
                    self.param_names(c, out);
                }
            }
            Macrocall => {
                for c in self.kids(n).into_iter().skip(1) {
                    self.param_names(c, out);
                }
            }
            _ => {}
        }
    }

    fn where_names(&self, nodes: &[usize], out: &mut HashSet<String>) {
        for &w in nodes {
            match self.kind(w) {
                Braces => self.where_names(&self.kids(w), out),
                Subtype | Supertype if self.nkids(w) > 0 => self.where_names(&self.kids(w)[..1], out),
                _ => {
                    if let Some(nm) = self.name_of(w) {
                        out.insert(nm);
                    }
                }
            }
        }
    }

    // --- local scopes -----------------------------------------------------------------------
    fn lhs_names(&self, n: usize, out: &mut HashSet<String>) {
        if let Some(nm) = self.name_of(n) {
            out.insert(nm);
            return;
        }
        let k = self.kind(n);
        if matches!(k, Tuple | Parens) {
            for c in self.kids(n) {
                self.lhs_names(c, out);
            }
        } else if matches!(k, DoubleColon | Splat) && self.nkids(n) > 0 && (k == Splat || self.call_kind(n) == 1) {
            self.lhs_names(self.child(n, 0).unwrap(), out);
        }
    }

    fn decl_names(&self, n: usize, global: bool, locals: &mut HashSet<String>, globals: &mut HashSet<String>) {
        let nk = self.kind(n);
        for c in self.kids(n) {
            let ck = self.kind(c);
            if ck == Eq && self.nkids(c) > 0 {
                self.lhs_names(self.child(c, 0).unwrap(), if global { &mut *globals } else { &mut *locals });
                for x in self.kids(c).into_iter().skip(1) {
                    self.scan(x, locals, globals, Some(Eq));
                }
            } else if matches!(ck, Local | Global | Const) {
                self.scan(c, locals, globals, Some(nk));
            } else {
                self.lhs_names(c, if global { &mut *globals } else { &mut *locals });
            }
        }
    }

    fn scan(&self, n: usize, locals: &mut HashSet<String>, globals: &mut HashSet<String>, parent: Option<K>) {
        if self.terminal(n) {
            return;
        }
        let k = self.kind(n);
        if (k == Eq && !parent.is_some_and(is_kw_parent)) || k == OpEq {
            if self.nkids(n) > 0 {
                self.lhs_names(self.child(n, 0).unwrap(), locals);
                for c in self.kids(n).into_iter().skip(1) {
                    self.scan(c, locals, globals, Some(k));
                }
            }
            return;
        }
        if matches!(k, Local | Const) {
            self.decl_names(n, false, locals, globals);
            return;
        }
        if k == Global {
            self.decl_names(n, true, locals, globals);
            return;
        }
        if k == Function {
            if self.nkids(n) > 0 {
                if let DefTarget::Name(p) = self.def_target(self.unwrap_sig(self.child(n, 0).unwrap()).0) {
                    if p.len() == 1 {
                        locals.insert(p[0].clone());
                    }
                }
            }
            return;
        }
        if is_scope(k) {
            return;
        }
        if k == Macrocall {
            let mp = self.macro_path(n);
            let m = mp.as_ref().and_then(|p| p.last()).map(String::as_str);
            if m.is_some_and(|m| TRANSPARENT.contains(&m)) || (is_code_macro(m) && !m.is_some_and(|m| CODE_SCOPE.contains(&m))) {
                for c in self.kids(n).into_iter().skip(1) {
                    self.scan(c, locals, globals, Some(k));
                }
            }
            return;
        }
        for c in self.kids(n) {
            self.scan(c, locals, globals, Some(k));
        }
    }

    fn scope(&self, nodes: &[usize], params: HashSet<String>) -> (HashSet<String>, HashSet<String>) {
        let (mut locals, mut globals) = (params, HashSet::new());
        for &x in nodes {
            self.scan(x, &mut locals, &mut globals, None);
        }
        let locals = locals.difference(&globals).cloned().collect();
        (locals, globals)
    }

    fn is_global_decl(&self, env: &Env, name: &str) -> bool {
        let mut s = env.scopes.clone();
        while let Some(node) = s {
            if node.globals.contains(name) {
                return true;
            }
            if node.locals.contains(name) {
                return false;
            }
            s = node.parent.clone();
        }
        false
    }

    fn is_local(&self, env: &Env, name: &str) -> bool {
        let mut s = env.scopes.clone();
        while let Some(node) = s {
            if node.globals.contains(name) {
                return false;
            }
            if node.locals.contains(name) {
                return true;
            }
            s = node.parent.clone();
        }
        false
    }

    // --- records ----------------------------------------------------------------------------
    fn add_def(&mut self, env: &Env, kind: &str, node: usize, name: Option<String>, qual: Option<Vec<String>>, tkind: Option<&str>) -> usize {
        let (start, end) = (self.t.node(node).start, self.t.node(node).end);
        let line = self.line(start);
        self.m.defs.push(Def { ctx: env.ctx, kind: kind.into(), name, qual, start, end, line, tkind: tkind.map(Into::into), annotations: Vec::new(), wrappers: Vec::new(), transparent: false, params: None, returns: None, alias: None, supertype: None });
        self.m.defs.len() - 1
    }

    fn add_opaque(&mut self, env: &Env, reason: &str, target: Target) {
        self.m.opaque.push(Opaque { ctx: env.ctx, reason: reason.into(), target, wrapper: None });
    }

    fn add_site(&mut self, n: usize, env: &Env, callee: Vec<String>, kind: &str) {
        let scope = if kind == "macro" {
            "global"
        } else if self.is_local(env, &callee[0]) {
            if callee.len() == 1 {
                "local"
            } else {
                "property"
            }
        } else {
            "global"
        };
        let (start, end) = (self.t.node(n).start, self.t.node(n).end);
        let line = self.line(start);
        let binder = Self::binding_scope(env, &callee[0]).filter(|_| scope == "local");
        let local_scope = binder.as_ref().map_or(0, |s| Rc::as_ptr(s) as usize);
        self.kept.extend(binder);
        self.m.sites.push(Site { ctx: env.ctx, caller: env.caller, callee, kind: kind.into(), scope: scope.into(), start, end, line, args: None, via: self.via.clone(), local_def: None, value: false, local_scope });
    }

    /// a name used as an argument or given to another name.
    fn value_site(&mut self, n: usize, env: &Env) {
        if env.mode == Mode::Quote || !self.via.is_empty() {
            return;
        }
        if let Some(path) = self.path_of(n).filter(|p| !self.is_local(env, &p[0])) {
            self.add_site(n, env, path, "value");
            if let Some(site) = self.m.sites.last_mut() {
                site.value = true;
            }
        }
    }

    /// The scope that binds a local name.
    fn binding_scope(env: &Env, name: &str) -> Option<Rc<ScopeNode>> {
        let mut s = env.scopes.clone();
        while let Some(node) = s {
            if node.globals.contains(name) {
                return None;
            }
            if node.locals.contains(name) {
                return Some(node);
            }
            s = node.parent.clone();
        }
        None
    }

    /// a call of a function defined in an enclosing function, when that is the only thing its name is
    /// bound to there.
    fn bind_local_functions(&mut self) {
        for i in 0..self.m.sites.len() {
            let s = &self.m.sites[i];
            if s.local_scope == 0 {
                continue;
            }
            let found: Vec<&(usize, String, usize, usize)> = self.local_functions.iter().filter(|(scope, name, _, _)| *scope == s.local_scope && *name == s.callee[0]).collect();
            if let [(_, name, def, outer)] = found[..] {
                if !self.assigns(*outer, name) {
                    self.m.sites[i].local_def = Some(*def);
                }
            }
        }
    }

    /// Something other than a function definition binds the name below a node.
    fn assigns(&self, n: usize, name: &str) -> bool {
        let mut names = HashSet::new();
        match self.kind(n) {
            Eq | OpEq | In | Arrow if self.nkids(n) > 0 => self.lhs_names(self.child(n, 0).unwrap(), &mut names),
            Local | Global => self.kids(n).into_iter().for_each(|c| self.lhs_names(c, &mut names)),
            Function if self.nkids(n) > 0 => {
                let head = self.unwrap_sig(self.child(n, 0).unwrap()).0;
                if self.kind(head) == Call {
                    self.call_parts(head).1.into_iter().for_each(|a| self.param_names(a, &mut names));
                }
            }
            _ => {}
        }
        names.contains(name) || self.kids(n).into_iter().any(|c| self.assigns(c, name))
    }

    /// what the source says about the type of an expression.
    fn arg(&self, n: usize, env: &Env) -> Arg {
        match self.kind(n) {
            Integer => Arg::Literal("Int".into()),
            Float => Arg::Literal("Float64".into()),
            Bool => Arg::Literal("Bool".into()),
            StringN => Arg::Literal("String".into()),
            Parens if self.nkids(n) == 1 => self.arg(self.child(n, 0).unwrap(), env),
            DoubleColon if self.nkids(n) == 2 => self.path_of(self.child(n, 1).unwrap()).map_or(Arg::Any, Arg::Typed),
            Call if self.call_kind(n) == 0 && self.nkids(n) > 0 => match self.path_of(self.child(n, 0).unwrap()) {
                Some(p) if !self.is_local(env, &p[0]) => Arg::Call(p),
                _ => Arg::Any,
            },
            _ => match self.name_of(n) {
                Some(name) => Self::binding_scope(env, &name).and_then(|s| s.types.get(&name).cloned()).unwrap_or(Arg::Any),
                None => Arg::Any,
            },
        }
    }

    /// The positional arguments of a call; `None` with a splat.
    fn args(&self, nodes: &[usize], env: &Env) -> Option<Vec<Arg>> {
        let mut out = Vec::new();
        for &a in nodes {
            match self.kind(a) {
                Eq | Parameters => {}
                Splat => return None,
                // the function of a `do` block comes first
                Do => out.insert(0, Arg::Any),
                _ => out.push(self.arg(a, env)),
            }
        }
        Some(out)
    }

    /// The positional parameters of a signature; the names after `where` are no types.
    fn params(&self, nodes: &[usize], free: &HashSet<String>) -> Vec<Param> {
        nodes.iter().filter(|&&n| self.kind(n) != Parameters).map(|&n| {
            let (mut n, mut optional, mut splat) = (n, false, false);
            loop {
                match self.kind(n) {
                    Eq if self.nkids(n) > 0 => optional = true,
                    Splat if self.nkids(n) > 0 => splat = true,
                    _ => break,
                }
                n = self.child(n, 0).unwrap();
            }
            let ty = (self.kind(n) == DoubleColon).then(|| self.kids(n).last().and_then(|&t| self.path_of(t)).filter(|p| !free.contains(&p[0])).unwrap_or_default());
            Param { ty: ty.filter(|t| *t != ["Any"]), optional, splat }
        }).collect()
    }

    /// The types of the parameters and locals of a function that are bound once in it.
    fn local_types(&self, params: &[usize], body: &[usize], env: &Env, free: &HashSet<String>) -> std::collections::HashMap<String, Arg> {
        let mut out = std::collections::HashMap::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut stack: Vec<usize> = body.iter().rev().copied().collect();
        for &p in params {
            let mut names = HashSet::new();
            self.param_names(p, &mut names);
            let target = if self.kind(p) == Eq && self.nkids(p) > 0 { self.child(p, 0).unwrap() } else { p };
            let typed = match self.arg(target, env) {
                Arg::Typed(t) if self.kind(target) == DoubleColon && !free.contains(&t[0]) => Arg::Typed(t),
                _ => Arg::Any,
            };
            for name in names {
                seen.insert(name.clone());
                out.insert(name, typed.clone());
            }
        }
        while let Some(n) = stack.pop() {
            if matches!(self.kind(n), Eq | OpEq | In) && self.nkids(n) > 1 {
                let mut names = HashSet::new();
                self.lhs_names(self.child(n, 0).unwrap(), &mut names);
                let single = self.kind(n) == Eq && self.name_of(self.child(n, 0).unwrap()).is_some();
                for name in names {
                    let value = if single && seen.insert(name.clone()) { self.arg(self.child(n, 1).unwrap(), env) } else { Arg::Any };
                    seen.insert(name.clone());
                    out.insert(name, value);
                }
            }
            stack.extend(self.kids(n).into_iter().rev());
        }
        out
    }

    // --- module-level statements --------------------------------------------------------------
    fn stmts(&mut self, nodes: &[usize], env: &Env) {
        for &n in nodes {
            self.stmt(n, env);
        }
    }

    fn sorted(names: HashSet<String>) -> Vec<String> {
        let mut v: Vec<String> = names.into_iter().collect();
        v.sort();
        v
    }

    fn stmt(&mut self, n: usize, env: &Env) {
        let k = self.kind(n);
        let kids = self.kids(n);
        match k {
            Toplevel | Block | Typegroup | Else => self.stmts(&kids, env),
            Doc => {
                if let Some(&first) = kids.first() {
                    self.expr(first, env);
                }
                self.stmts(kids.get(1..).unwrap_or(&[]), env);
            }
            If | Elseif => {
                if let Some(&first) = kids.first() {
                    self.expr(first, env);
                }
                self.stmts(kids.get(1..).unwrap_or(&[]), env);
            }
            Module => self.module_decl(n, env),
            Using | Import => self.import_stmt(n, env),
            Export => {
                let names = kids.iter().filter_map(|&c| self.export_name(c)).collect();
                self.m.exports.push(Export { ctx: env.ctx, names });
            }
            Public => {}
            Macrocall => self.macro_(n, env),
            Const | Global => self.const_stmt(n, env, if k == Const { "const" } else { "global" }),
            Eq if !kids.is_empty() => {
                let mut names = HashSet::new();
                self.lhs_names(kids[0], &mut names);
                for nm in Self::sorted(names) {
                    self.add_def(env, "global", n, Some(nm), None, None);
                }
                self.lhs_sites(kids[0], env);
                for &c in &kids[1..] {
                    self.expr(c, env);
                }
            }
            _ => {
                if k == Call {
                    self.include_stmt(n, env);
                }
                self.expr(n, env);
            }
        }
    }

    /// Name in export/import lists: identifiers, operators, var"…", @macros, :op.
    fn export_name(&self, c: usize) -> Option<String> {
        let k = self.kind(c);
        if k == MacroName && self.nkids(c) == 1 {
            return self.name_of(self.child(c, 0).unwrap()).map(|n| format!("@{n}"));
        }
        if k == Identifier && self.terminal(c) {
            return Some(self.text(c));
        }
        if matches!(k, Quote | Parens) && self.nkids(c) == 1 {
            return self.export_name(self.child(c, 0).unwrap());
        }
        self.name_of(c)
    }

    fn module_decl(&mut self, n: usize, env: &Env) {
        let kids: Vec<usize> = self.kids(n).into_iter().filter(|&c| self.kind(c) != VERSION).collect();
        let name = kids.first().and_then(|&c| self.name_of(c));
        let Some(name) = name else {
            self.add_opaque(env, "module", Target::current());
            return;
        };
        let node = self.t.node(n);
        let (start, end) = (node.start, node.end);
        let line = self.line(start);
        self.m.contexts.push(Context { parent: Some(env.ctx), name: Some(name), bare: self.flags(n) & 256 != 0, start, end, line });
        let inner = Env { ctx: self.m.contexts.len() - 1, caller: None, scopes: None, mode: Mode::Global, interp: None };
        for &b in &kids[1..] {
            if self.kind(b) == Block {
                let bk = self.kids(b);
                self.stmts(&bk, &inner);
            }
        }
    }

    fn import_path(&self, n: usize) -> Option<MPath> {
        if self.kind(n) != Importpath {
            return None;
        }
        let (mut dots, mut names) = (0, Vec::new());
        for c in self.kids(n) {
            if self.kind(c) == Dot && self.terminal(c) {
                dots += 1;
            } else if self.kind(c) == DotsIdentifier {
                dots += 2;
            } else {
                names.push(self.export_name(c)?);
            }
        }
        Some(MPath { dots, names })
    }

    fn import_item(&self, n: usize) -> (Option<MPath>, Option<String>) {
        if self.kind(n) == As && self.nkids(n) == 2 {
            let p = self.import_path(self.child(n, 0).unwrap());
            let alias = self.export_name(self.child(n, 1).unwrap());
            return if p.is_some() && alias.is_some() { (p, alias) } else { (None, None) };
        }
        (self.import_path(n), None)
    }

    fn import_stmt(&mut self, n: usize, env: &Env) {
        let kind = if self.kind(n) == Using { "using" } else { "import" };
        for c in self.kids(n) {
            if self.kind(c) == Colon && self.nkids(c) > 0 {
                let ck = self.kids(c);
                let (module, malias) = self.import_item(ck[0]);
                let mut names = Some(Vec::new());
                for &x in &ck[1..] {
                    let (p, alias) = self.import_item(x);
                    match p {
                        Some(p) if p.dots == 0 && !p.names.is_empty() => names.as_mut().unwrap().push(ImportName { path: p.names, alias }),
                        _ => {
                            names = None;
                            break;
                        }
                    }
                }
                match (module, malias, names) {
                    (Some(module), None, Some(names)) => {
                        self.m.imports.push(Import { ctx: env.ctx, kind: kind.into(), module, names: Some(names), alias: None })
                    }
                    _ => self.add_opaque(env, "import", Target::current()),
                }
            } else {
                let (p, alias) = self.import_item(c);
                match p {
                    Some(p) if !p.names.is_empty() => {
                        self.m.imports.push(Import { ctx: env.ctx, kind: kind.into(), module: p, names: None, alias })
                    }
                    _ => self.add_opaque(env, "import", Target::current()),
                }
            }
        }
    }

    fn const_stmt(&mut self, n: usize, env: &Env, kind: &str) {
        for c in self.kids(n) {
            let ck = self.kind(c);
            let cc = self.kids(c);
            if ck == Eq && !cc.is_empty() {
                let mut names = HashSet::new();
                self.lhs_names(cc[0], &mut names);
                for nm in Self::sorted(names) {
                    let def = self.add_def(env, kind, c, Some(nm), None, None);
                    if kind == "const" && cc.len() == 2 && self.name_of(cc[0]).is_some() {
                        self.m.defs[def].alias = self.path_of(cc[1]);
                    }
                }
                if kind == "const" && cc.len() == 2 {
                    if let Some(name) = self.name_of(cc[0]) {
                        if let Some(into) = self.include_into(cc[1]) {
                            self.include_aliases.push(((env.ctx, name), into));
                        }
                    }
                }
                self.lhs_sites(cc[0], env);
                for &x in &cc[1..] {
                    self.expr(x, env);
                }
            } else if matches!(ck, Global | Const) {
                self.const_stmt(c, env, kind);
            } else {
                let mut names = HashSet::new();
                self.lhs_names(c, &mut names);
                for nm in Self::sorted(names) {
                    self.add_def(env, if kind == "global" { "globaldecl" } else { kind }, c, Some(nm), None, None);
                }
            }
        }
    }

    fn include_into(&self, rhs: usize) -> Option<Target> {
        if self.kind(rhs) == Call && self.call_kind(rhs) == 0 && self.nkids(rhs) == 2 {
            let p = self.path_of(self.child(rhs, 0).unwrap())?;
            if [vec!["IncludeInto"], vec!["Base", "IncludeInto"], vec!["Core", "IncludeInto"]].iter().any(|q| *q == p) {
                return self.module_expr(self.child(rhs, 1).unwrap());
            }
        }
        None
    }

    fn include_stmt(&mut self, n: usize, env: &Env) {
        if self.call_kind(n) != 0 || self.nkids(n) == 0 {
            return;
        }
        let kids = self.kids(n);
        let Some(p) = self.path_of(kids[0]) else { return };
        let args = &kids[1..];
        let (lit, into) = if args.len() == 1 {
            let Some(lit) = self.string_literal(args[0]) else { return };
            if p == ["include"] {
                (lit, Target::current())
            } else if p.len() >= 2 && p.last().unwrap() == "include" {
                (lit, Target::Path(MPath { dots: 0, names: p[..p.len() - 1].to_vec() }))
            } else {
                if p.len() == 1 {
                    self.alias_calls.push((env.ctx, p[0].clone(), lit));
                }
                return;
            }
        } else if args.len() == 2 && (p == ["include"] || p == ["Base", "include"] || p == ["Core", "include"]) {
            match (self.string_literal(args[1]), self.module_expr(args[0])) {
                (Some(lit), Some(into)) => (lit, into),
                _ => return,
            }
        } else {
            return;
        };
        self.m.includes.push(Include { ctx: env.ctx, path: lit, into });
        self.static_includes.insert(n);
    }

    // --- expressions --------------------------------------------------------------------------
    fn lhs_sites(&mut self, n: usize, env: &Env) {
        let k = self.kind(n);
        let kids = self.kids(n);
        if matches!(k, Ref | Dot) {
            for c in kids {
                self.expr(c, env);
            }
        } else if matches!(k, Tuple | Parens) {
            for c in kids {
                self.lhs_sites(c, env);
            }
        } else if matches!(k, DoubleColon | Splat) && !kids.is_empty() {
            self.lhs_sites(kids[0], env);
            for &c in &kids[1..] {
                self.expr(c, env);
            }
        }
    }

    fn quote_env(env: &Env) -> Env {
        Env { ctx: env.ctx, caller: env.caller, scopes: env.scopes.clone(), mode: Mode::Quote, interp: Some(Rc::new(env.clone())) }
    }

    fn expr(&mut self, n: usize, env: &Env) {
        if self.terminal(n) {
            return;
        }
        let k = self.kind(n);
        let kids = self.kids(n);
        if env.mode == Mode::Quote {
            if k == Dollar {
                let interp = env.interp.clone().unwrap();
                for c in kids {
                    self.expr(c, &interp);
                }
            } else {
                let inner = if k == Quote { Self::quote_env(env) } else { env.clone() };
                for c in kids {
                    self.expr(c, &inner);
                }
            }
            return;
        }
        match k {
            Quote => {
                let inner = Self::quote_env(env);
                for c in kids {
                    self.expr(c, &inner);
                }
            }
            Dollar if env.interp.is_some() => {
                let interp = env.interp.clone().unwrap();
                for c in kids {
                    self.expr(c, &interp);
                }
            }
            Call | Dotcall => self.call(n, env),
            Macrocall => self.macro_(n, env),
            Function => self.function(n, env),
            Macro => self.macro_def(n, env),
            Arrow => self.lambda(n, env),
            Let => self.let_(n, env),
            For => self.loop_(n, env),
            While => {
                if let Some(&first) = kids.first() {
                    self.expr(first, env);
                }
                self.block_scope(kids.get(1..).unwrap_or(&[]), env, HashSet::new());
            }
            Try => self.try_(n, env),
            Generator => self.generator(n, env),
            Struct => self.struct_(n, env),
            Abstract | Primitive => self.type_decl(n, env, if k == Abstract { "abstract" } else { "primitive" }),
            Module if env.mode == Mode::Global => self.module_decl(n, env),
            Using | Import => {
                if env.mode == Mode::Global {
                    self.import_stmt(n, env);
                }
            }
            Eq | OpEq if !kids.is_empty() => {
                if let [_, value] = kids[..] {
                    self.value_site(value, env);
                }
                self.lhs_sites(kids[0], env);
                for &c in &kids[1..] {
                    self.expr(c, env);
                }
            }
            Global => {
                for &c in &kids {
                    let mut names = HashSet::new();
                    let target = if self.kind(c) == Eq && self.nkids(c) > 0 { self.child(c, 0).unwrap() } else { c };
                    self.lhs_names(target, &mut names);
                    let kind = if self.kind(c) == Eq { "global" } else { "globaldecl" };
                    for nm in Self::sorted(names) {
                        self.add_def(env, kind, c, Some(nm), None, None);
                    }
                }
                self.decl_sites(n, env);
            }
            Local | Const => self.decl_sites(n, env),
            _ => {
                for c in kids {
                    if self.kind(c) == Eq && is_kw_parent(k) && self.nkids(c) > 0 {
                        for x in self.kids(c).into_iter().skip(1) {
                            self.expr(x, env);
                        }
                    } else {
                        self.expr(c, env);
                    }
                }
            }
        }
    }

    fn decl_sites(&mut self, n: usize, env: &Env) {
        for c in self.kids(n) {
            let ck = self.kind(c);
            if ck == Eq && self.nkids(c) > 0 {
                let cc = self.kids(c);
                self.lhs_sites(cc[0], env);
                for &x in &cc[1..] {
                    self.expr(x, env);
                }
            } else if matches!(ck, Local | Global | Const) {
                self.expr(c, env);
            }
        }
    }

    fn local_mode(env: &Env) -> Mode {
        if is_module_level(env.mode) {
            Mode::LocalMl
        } else {
            env.mode
        }
    }

    fn block_scope(&mut self, body: &[usize], env: &Env, params: HashSet<String>) {
        let inner = env.with(None, Some(self.scope(body, params)), Some(Self::local_mode(env)));
        for &c in body {
            self.expr(c, &inner);
        }
    }

    fn try_(&mut self, n: usize, env: &Env) {
        for c in self.kids(n) {
            let ck = self.kind(c);
            let cc = self.kids(c);
            if ck == Catch {
                let mut params = HashSet::new();
                if let Some(&v) = cc.first() {
                    if let Some(nm) = self.name_of(v) {
                        params.insert(nm);
                    }
                }
                self.block_scope(cc.get(1..).unwrap_or(&[]), env, params);
            } else if matches!(ck, Else | Finally) {
                self.block_scope(&cc, env, HashSet::new());
            } else {
                self.block_scope(&[c], env, HashSet::new());
            }
        }
    }

    fn param_sites(&mut self, n: usize, env: &Env) {
        if self.terminal(n) {
            return;
        }
        let k = self.kind(n);
        let kids = self.kids(n);
        match k {
            Eq if !kids.is_empty() => {
                self.param_sites(kids[0], env);
                for &c in &kids[1..] {
                    self.expr(c, env);
                }
            }
            DoubleColon => {
                if self.call_kind(n) == 1 && !kids.is_empty() {
                    self.param_sites(kids[0], env);
                    for &c in &kids[1..] {
                        self.expr(c, env);
                    }
                } else {
                    for c in kids {
                        self.expr(c, env);
                    }
                }
            }
            Splat | Tuple | Parameters | Parens => {
                for c in kids {
                    self.param_sites(c, env);
                }
            }
            Macrocall => {
                for &c in kids.iter().skip(1) {
                    self.param_sites(c, env);
                }
            }
            _ => {
                if self.name_of(n).is_none() {
                    self.expr(n, env);
                }
            }
        }
    }

    fn call(&mut self, n: usize, env: &Env) {
        let kids = self.kids(n);
        let mut args: &[usize] = &kids;
        if self.call_kind(n) == 0 && !kids.is_empty() {
            let c = kids[0];
            args = &kids[1..];
            let callee = if self.kind(c) == Curly && self.nkids(c) > 0 { self.path_of(self.child(c, 0).unwrap()) } else { self.path_of(c) };
            match callee {
                Some(callee) if !(callee.len() == 1 && SPECIAL_FORMS.contains(&callee[0].as_str())) => {
                    self.add_site(n, env, callee.clone(), "call");
                    let known = self.args(args, env);
                    if let Some(site) = self.m.sites.last_mut() {
                        site.args = known;
                    }
                    if self.kind(c) == Curly {
                        for x in self.kids(c).into_iter().skip(1) {
                            self.expr(x, env);
                        }
                    }
                    if is_module_level(env.mode) && !self.static_includes.contains(&n) {
                        self.eval_call(&callee, args, env);
                    }
                }
                _ => self.expr(c, env),
            }
        }
        // `x |> f` calls f(x)
        if self.call_kind(n) == 1 && kids.len() == 3 && self.text(kids[1]) == "|>" {
            if let Some(callee) = self.path_of(kids[2]) {
                self.add_site(kids[2], env, callee, "call");
                let known = vec![self.arg(kids[0], env)];
                if let Some(site) = self.m.sites.last_mut() {
                    site.args = Some(known);
                }
            }
        }
        for &a in args {
            let ak = self.kind(a);
            let given = if ak == Eq && self.nkids(a) == 2 { self.child(a, 1).unwrap() } else { a };
            if self.call_kind(n) == 0 {
                self.value_site(given, env);
            }
            if ak == Eq && self.nkids(a) > 0 {
                for x in self.kids(a).into_iter().skip(1) {
                    self.expr(x, env);
                }
            } else if ak == Do {
                self.do_(a, env);
            } else {
                self.expr(a, env);
            }
        }
    }

    fn eval_call(&mut self, callee: &[String], args: &[usize], env: &Env) {
        let c: Vec<&str> = callee.iter().map(String::as_str).collect();
        let known: &[&[&str]] = &[
            &["eval"], &["Core", "eval"], &["Base", "eval"], &["include"], &["Base", "include"], &["Core", "include"],
            &["include_string"], &["Base", "include_string"],
        ];
        if !known.iter().any(|k| *k == c.as_slice()) {
            return;
        }
        let name = *c.last().unwrap();
        let target = if c == ["eval"] || (name == "include" && args.len() == 1) {
            Some(Target::current())
        } else if (name == "eval" || name == "include") && args.len() >= 2 {
            self.module_expr(args[0])
        } else if name == "include_string" && !args.is_empty() {
            self.module_expr(if args.len() == 4 { args[1] } else { args[0] })
        } else {
            None
        };
        if let Some(t) = target {
            self.add_opaque(env, "eval", t);
        }
    }

    fn do_(&mut self, n: usize, env: &Env) {
        let kids = self.kids(n);
        let mut params = HashSet::new();
        if let Some(&first) = kids.first() {
            self.param_names(first, &mut params);
        }
        let body = kids.get(1..).unwrap_or(&[]);
        let inner = env.with(None, Some(self.scope(body, params)), Some(Mode::None));
        if let Some(&first) = kids.first() {
            self.param_sites(first, &inner);
        }
        for &c in body {
            self.expr(c, &inner);
        }
    }

    fn lambda(&mut self, n: usize, env: &Env) {
        let kids = self.kids(n);
        let mut params = HashSet::new();
        let head = kids.first().copied();
        if let Some(head) = head {
            let (h, wheres, _) = self.unwrap_sig(head);
            self.param_names(h, &mut params);
            self.where_names(&wheres, &mut params);
        }
        let body = kids.get(1..).unwrap_or(&[]);
        let inner = env.with(None, Some(self.scope(body, params)), Some(Mode::None));
        if let Some(head) = head {
            self.sig_sites(head, &inner);
        }
        for &c in body {
            self.expr(c, &inner);
        }
    }

    fn macro_(&mut self, n: usize, env: &Env) {
        let mp = self.macro_path(n);
        let m = mp.as_ref().and_then(|p| p.last().cloned());
        let m = m.as_deref();
        if let Some(mp) = &mp {
            self.add_site(n, env, mp.clone(), "macro");
        }
        let args: Vec<usize> = self.kids(n).into_iter().skip(1).collect();
        let first_def = self.m.defs.len();
        if m.is_some_and(|m| TRANSPARENT.contains(&m)) {
            for &a in &args {
                if self.kind(a) == Quote && self.flags(a) & 256 != 0 {
                    continue;
                }
                if env.mode == Mode::Global {
                    self.stmt(a, env);
                } else {
                    self.expr(a, env);
                }
            }
            if !matches!(m, Some("@doc" | "@static")) {
                self.annotate(first_def, mp.as_ref());
            }
        } else if m == Some("@eval") {
            if args.len() == 1 {
                let inner = Env { ctx: env.ctx, caller: env.caller, scopes: None, mode: Mode::Global, interp: Some(Rc::new(env.clone())) };
                let a = args[0];
                let body = if self.kind(a) == Quote && self.flags(a) & 256 == 0 { self.kids(a) } else { vec![a] };
                self.stmts(&body, &inner);
            } else if is_module_level(env.mode) {
                if let Some(into) = args.first().and_then(|&a| self.module_expr(a)) {
                    // `@eval M x = expr` with a plain body (no `$`, no definition, no
                    // macro, no import, no eval/include) only (re)binds `x` in `M`: that name is opaque, `M` is not
                    match args.get(1).and_then(|&b| self.plain_assignments(b)) {
                        Some(names) => {
                            for name in names {
                                self.add_opaque(env, "eval", Target::Name { name });
                            }
                        }
                        None => self.add_opaque(env, "eval", into),
                    }
                }
            }
        } else if is_code_macro(m) {
            let inner = if m.is_some_and(|m| CODE_SCOPE.contains(&m)) {
                env.with(None, Some(self.scope(&args, HashSet::new())), Some(Self::local_mode(env)))
            } else {
                env.clone()
            };
            for &a in &args {
                self.expr(a, &inner);
            }
        } else if is_value_macro(m) {
        } else if m == Some("@enum") && env.mode == Mode::Global && !args.is_empty() {
            self.enum_stmt(n, &args, env);
        } else if m == Some("@deprecate") && env.mode == Mode::Global && args.len() >= 2 {
            match self.def_target(self.unwrap_sig(args[0]).0) {
                DefTarget::Name(p) => {
                    let (name, qual) = (p.last().unwrap().clone(), p[..p.len() - 1].to_vec());
                    self.add_def(env, "method", n, Some(name.clone()), if qual.is_empty() { None } else { Some(qual) }, None);
                    let no_export = args.len() >= 3 && self.kind(args[2]) == Bool && self.text(args[2]) == "false";
                    if p.len() == 1 && !no_export {
                        self.m.exports.push(Export { ctx: env.ctx, names: vec![name] });
                    }
                }
                DefTarget::Opaque(t) => self.add_opaque(env, "def", t),
                _ => self.add_opaque(env, "def", Target::current()),
            }
        } else if env.mode == Mode::Global && args.len() == 1 && mp.is_some() && self.is_definition(args[0]) {
            // modeled, active only once the resolver proves the macro transparent
            let k = self.m.opaque.len();
            self.m.opaque.push(Opaque { ctx: env.ctx, reason: "macro".into(), target: Target::current(), wrapper: mp.clone() });
            self.stmt(args[0], env);
            for d in &mut self.m.defs[first_def..] {
                d.wrappers.push(k);
            }
            self.annotate(first_def, mp.as_ref());
        } else if is_module_level(env.mode) {
            self.add_opaque(env, "macro", Target::current());
        } else if let (1, Some(mp)) = (args.len(), &mp) {
            // the calls of the argument, once the macro is proven to return it unchanged
            self.via.push(mp.clone());
            self.expr(args[0], env);
            self.via.pop();
        }
    }

    /// a definition, possibly under further macros that model their argument.
    fn is_definition(&self, n: usize) -> bool {
        match self.kind(n) {
            Function | Struct | Abstract | Primitive | Macro => true,
            Macrocall => {
                let m = self.macro_path(n).and_then(|p| p.last().cloned());
                let args: Vec<usize> = self.kids(n).into_iter().skip(1).collect();
                let modeled = m.as_deref().is_some_and(|m| TRANSPARENT.contains(&m) || !(m == "@eval" || m == "@enum" || m == "@deprecate" || is_code_macro(Some(m)) || is_value_macro(Some(m))));
                modeled && args.len() == 1 && self.is_definition(args[0])
            }
            _ => false,
        }
    }

    /// the macro on the outermost definitions added since `first`.
    fn annotate(&mut self, first: usize, mp: Option<&Vec<String>>) {
        let Some(mp) = mp else { return };
        let spans: Vec<(usize, usize)> = self.m.defs[first..].iter().map(|d| (d.start, d.end)).collect();
        for (i, &(s, e)) in spans.iter().enumerate() {
            let nested = spans.iter().enumerate().any(|(j, &(s2, e2))| j != i && s2 <= s && e <= e2 && (s2, e2) != (s, e));
            if !nested {
                self.m.defs[first + i].annotations.insert(0, mp.clone());
            }
        }
    }

    /// `macro m(ex) esc(ex) end` and the equivalent forms.
    fn identity_macro(&self, args: &[usize], body: &[usize]) -> bool {
        let [p] = args else { return false };
        if self.kind(*p) != Identifier {
            return false;
        }
        let Some(param) = self.name_of(*p) else { return false };
        let mut stmts = body.to_vec();
        while stmts.len() == 1 && self.kind(stmts[0]) == Block {
            stmts = self.kids(stmts[0]);
        }
        let [mut s] = stmts[..] else { return false };
        let mut quotes = 0i32;
        loop {
            match self.kind(s) {
                Parens | Block | Return if self.nkids(s) == 1 => s = self.child(s, 0).unwrap(),
                Quote if self.nkids(s) == 1 && self.flags(s) & 256 == 0 => {
                    quotes += 1;
                    s = self.child(s, 0).unwrap();
                }
                Dollar if self.nkids(s) == 1 => {
                    quotes -= 1;
                    s = self.child(s, 0).unwrap();
                }
                _ => break,
            }
        }
        if quotes != 0 {
            return false;
        }
        if self.kind(s) == Call && self.nkids(s) == 2 {
            let (callee, arg) = (self.child(s, 0).unwrap(), self.child(s, 1).unwrap());
            return self.name_of(callee).as_deref() == Some("esc") && self.kind(arg) == Identifier && self.name_of(arg).as_deref() == Some(param.as_str());
        }
        self.kind(s) == Identifier && self.name_of(s).as_deref() == Some(param.as_str())
    }

    fn enum_stmt(&mut self, n: usize, args: &[usize], env: &Env) {
        let mut t = args[0];
        if self.kind(t) == DoubleColon && self.nkids(t) > 0 {
            t = self.child(t, 0).unwrap();
        }
        let Some(name) = self.name_of(t) else {
            self.add_opaque(env, "macro", Target::current());
            return;
        };
        self.add_def(env, "type", n, Some(name), None, Some("enum"));
        let mut rest = args[1..].to_vec();
        if rest.len() == 1 && self.kind(rest[0]) == Block {
            rest = self.kids(rest[0]);
        }
        for mut v in rest {
            if self.kind(v) == Eq && self.nkids(v) > 0 {
                v = self.child(v, 0).unwrap();
            }
            if let Some(nm) = self.name_of(v) {
                self.add_def(env, "const", v, Some(nm), None, None);
            }
        }
    }

    fn function(&mut self, n: usize, env: &Env) {
        let kids = self.kids(n);
        let Some(&sig) = kids.first() else { return };
        let (head, wheres, rets) = self.unwrap_sig(sig);
        let target = self.def_target(head);
        let mut params = HashSet::new();
        if self.kind(head) == Call {
            let (callee, args) = self.call_parts(head);
            for &a in &args {
                self.param_names(a, &mut params);
            }
            if let Some(c) = callee {
                if self.kind(c) == Parens {
                    for x in self.kids(c) {
                        self.param_names(x, &mut params);
                    }
                }
            }
        } else if self.kind(head) == Tuple {
            self.param_names(head, &mut params);
        }
        self.where_names(&wheres, &mut params);
        let mut free = HashSet::new();
        self.where_names(&wheres, &mut free);
        let arguments = if self.kind(head) == Call { self.call_parts(head).1 } else { self.kids(head) };
        let mut caller = env.caller;
        let body = &kids[1..];
        let outermost = self.outer.is_none();
        self.outer.get_or_insert(n);
        if is_module_level(env.mode) {
            match target {
                DefTarget::Name(p) if env.mode == Mode::Global || p.len() > 1 || self.is_global_decl(env, &p[0]) => {
                    let (name, qual) = (p.last().unwrap().clone(), p[..p.len() - 1].to_vec());
                    let kind = if body.is_empty() { "decl" } else { "method" };
                    let idx = self.add_def(env, kind, n, Some(name), if qual.is_empty() { None } else { Some(qual) }, None);
                    if !body.is_empty() {
                        caller = Some(idx);
                        self.m.defs[idx].params = Some(self.params(&arguments, &free));
                        let value = match body {
                            [one] if self.kind(*one) == Block => self.kids(*one).last().copied(),
                            [one] => Some(*one),
                            _ => None,
                        };
                        self.m.defs[idx].returns = match rets.first() {
                            Some(&r) => self.path_of(r).filter(|p| !free.contains(&p[0])).map(Arg::Typed),
                            None => value.map(|v| self.arg(v, &env.with(None, Some((params.clone(), HashSet::new())), None))).filter(|a| *a != Arg::Any),
                        };
                    }
                }
                DefTarget::Callable => caller = Some(self.add_def(env, "callable", n, None, None, None)),
                DefTarget::Opaque(t) => self.add_opaque(env, "def", t),
                _ => {}
            }
        } else if let (DefTarget::Name(p), false) = (target, body.is_empty()) {
            // a function defined in a function
            if let Some(scope) = Self::binding_scope(env, &p[0]).filter(|_| p.len() == 1 && self.via.is_empty()) {
                let idx = self.add_def(env, "local", n, Some(p[0].clone()), None, None);
                self.local_functions.push((Rc::as_ptr(&scope) as usize, p[0].clone(), idx, self.outer.unwrap_or(n)));
                self.kept.push(scope);
            }
        }
        let mut inner = Env { caller, ..env.with(None, Some(self.scope(body, params)), Some(Mode::None)) };
        let types = self.local_types(&arguments, body, &inner, &free);
        if let Some(scope) = inner.scopes.as_mut().and_then(Rc::get_mut) {
            scope.types = types;
        }
        self.sig_sites(sig, &inner);
        for &c in body {
            self.expr(c, &inner);
        }
        if outermost {
            self.outer = None;
        }
    }

    fn sig_sites(&mut self, sig: usize, env: &Env) {
        let (head, wheres, rets) = self.unwrap_sig(sig);
        for w in wheres {
            let items = if self.kind(w) == Braces { self.kids(w) } else { vec![w] };
            for x in items {
                self.param_sites(x, env);
            }
        }
        for r in rets {
            self.expr(r, env);
        }
        match self.kind(head) {
            Call => {
                let (callee, args) = self.call_parts(head);
                if let Some(c) = callee {
                    match self.kind(c) {
                        Curly => {
                            for x in self.kids(c).into_iter().skip(1) {
                                self.param_sites(x, env);
                            }
                        }
                        Parens => {
                            for x in self.kids(c) {
                                self.param_sites(x, env);
                            }
                        }
                        DoubleColon => {
                            for x in self.kids(c) {
                                self.expr(x, env);
                            }
                        }
                        Dot if self.nkids(c) == 2 && self.path_of(self.child(c, 0).unwrap()).is_none() => {
                            self.expr(self.child(c, 0).unwrap(), env);
                        }
                        Dollar => self.expr(c, env),
                        _ => {}
                    }
                }
                for a in args {
                    self.param_sites(a, env);
                }
            }
            Tuple | Parens | DoubleColon | Splat | Parameters => self.param_sites(head, env),
            Dollar => self.expr(head, env),
            _ => {}
        }
    }

    fn macro_def(&mut self, n: usize, env: &Env) {
        let kids = self.kids(n);
        let Some(&head) = kids.first() else { return };
        let mut params: HashSet<String> = ["__source__", "__module__"].iter().map(|s| s.to_string()).collect();
        let mut args = Vec::new();
        let name = if self.kind(head) == Call && self.nkids(head) > 0 {
            args = self.kids(head)[1..].to_vec();
            for &a in &args {
                self.param_names(a, &mut params);
            }
            self.name_of(self.child(head, 0).unwrap())
        } else {
            self.name_of(head)
        };
        let body = &kids[1..];
        let mut caller = env.caller;
        if env.mode == Mode::Global {
            match name {
                Some(name) => {
                    let idx = self.add_def(env, if body.is_empty() { "decl" } else { "macro" }, n, Some(format!("@{name}")), None, None);
                    if !body.is_empty() {
                        caller = Some(idx);
                        self.m.defs[idx].transparent = self.identity_macro(&args, body);
                    }
                }
                None => self.add_opaque(env, "def", Target::current()),
            }
        }
        let inner = Env { caller, ..env.with(None, Some(self.scope(body, params)), Some(Mode::None)) };
        for a in args {
            self.param_sites(a, &inner);
        }
        for &c in body {
            self.expr(c, &inner);
        }
    }

    fn let_(&mut self, n: usize, env: &Env) {
        let mode = Self::local_mode(env);
        let kids = self.kids(n);
        let mut bound = HashSet::new();
        if let Some(&binds) = kids.first() {
            for b in self.kids(binds) {
                let e = env.with(None, Some((bound.clone(), HashSet::new())), Some(mode));
                if self.kind(b) == Eq && self.nkids(b) > 0 {
                    let bk = self.kids(b);
                    self.lhs_sites(bk[0], &e);
                    for &x in &bk[1..] {
                        self.expr(x, &e);
                    }
                    self.lhs_names(bk[0], &mut bound);
                } else {
                    if self.name_of(b).is_none() {
                        self.expr(b, &e);
                    }
                    self.lhs_names(b, &mut bound);
                }
            }
        }
        self.block_scope(kids.get(1..).unwrap_or(&[]), env, bound);
    }

    fn iteration_vars(&self, it: usize, out: &mut HashSet<String>) {
        for spec in self.kids(it) {
            if self.kind(spec) == In && self.nkids(spec) > 0 {
                let mut lhs = self.child(spec, 0).unwrap();
                if self.kind(lhs) == Outer && self.nkids(lhs) > 0 {
                    lhs = self.child(lhs, 0).unwrap();
                }
                self.lhs_names(lhs, out);
            }
        }
    }

    fn iteration_sites(&mut self, it: usize, outer: &Env, inner: &Env, mut first: bool) {
        for spec in self.kids(it) {
            if self.kind(spec) == In && self.nkids(spec) > 0 {
                let sk = self.kids(spec);
                self.lhs_sites(sk[0], inner);
                for &c in &sk[1..] {
                    self.expr(c, if first { outer } else { inner });
                }
                first = false;
            } else {
                self.expr(spec, inner);
            }
        }
    }

    fn loop_(&mut self, n: usize, env: &Env) {
        let kids = self.kids(n);
        let it = kids.first().copied();
        let mut vars = HashSet::new();
        if let Some(it) = it {
            if self.kind(it) == Iteration {
                self.iteration_vars(it, &mut vars);
            }
        }
        let body = kids.get(1..).unwrap_or(&[]);
        let inner = env.with(None, Some(self.scope(body, vars)), Some(Self::local_mode(env)));
        if let Some(it) = it {
            if self.kind(it) == Iteration {
                self.iteration_sites(it, env, &inner, true);
            } else {
                self.expr(it, env);
            }
        }
        for &c in body {
            self.expr(c, &inner);
        }
    }

    fn generator(&mut self, n: usize, env: &Env) {
        let kids = self.kids(n);
        let mut vars = HashSet::new();
        for &c in kids.iter().skip(1) {
            let it = if self.kind(c) == Filter && self.nkids(c) > 0 { self.child(c, 0).unwrap() } else { c };
            if self.kind(it) == Iteration {
                self.iteration_vars(it, &mut vars);
            }
        }
        let inner = env.with(None, Some(self.scope(&kids[..kids.len().min(1)], vars)), Some(Mode::None));
        if let Some(&first) = kids.first() {
            self.expr(first, &inner);
        }
        let mut first = true;
        for &c in kids.iter().skip(1) {
            let parts = if self.kind(c) == Filter { self.kids(c) } else { vec![c] };
            for p in parts {
                if self.kind(p) == Iteration {
                    self.iteration_sites(p, env, &inner, first);
                    first = false;
                } else {
                    self.expr(p, &inner);
                }
            }
        }
    }

    fn type_name(&self, sig: usize) -> Option<String> {
        let mut s = sig;
        if matches!(self.kind(s), Subtype | Supertype) && self.nkids(s) > 0 {
            s = self.child(s, 0).unwrap();
        }
        if self.kind(s) == Curly && self.nkids(s) > 0 {
            s = self.child(s, 0).unwrap();
        }
        self.name_of(s)
    }

    fn type_sig_sites(&mut self, sig: usize, env: &Env) {
        if matches!(self.kind(sig), Subtype | Supertype) && self.nkids(sig) == 2 {
            self.expr(self.child(sig, 1).unwrap(), env);
        }
    }

    fn supertype(&self, sig: usize) -> Option<Vec<String>> {
        (self.kind(sig) == Subtype && self.nkids(sig) > 1).then(|| self.kids(sig).last().and_then(|&t| self.path_of(t)).unwrap_or_default())
    }

    fn struct_(&mut self, n: usize, env: &Env) {
        let kids = self.kids(n);
        let Some(&sig) = kids.first() else { return };
        if env.mode == Mode::Global {
            if let Some(name) = self.type_name(sig) {
                let def = self.add_def(env, "type", n, Some(name), None, Some("struct"));
                self.m.defs[def].supertype = self.supertype(sig);
            }
        }
        self.type_sig_sites(sig, env);
        for &b in &kids[1..] {
            let items = if self.kind(b) == Block { self.kids(b) } else { vec![b] };
            for f in items {
                self.struct_item(f, env);
            }
        }
    }

    fn struct_item(&mut self, f: usize, env: &Env) {
        let k = self.kind(f);
        let kids = self.kids(f);
        match k {
            Function => {
                let e = if env.mode == Mode::Global { env.clone() } else { env.with(None, None, Some(Mode::None)) };
                self.function(f, &e);
            }
            DoubleColon => {
                for &c in kids.iter().skip(1) {
                    self.expr(c, env);
                }
            }
            Eq if !kids.is_empty() => {
                if self.kind(kids[0]) == DoubleColon {
                    for c in self.kids(kids[0]).into_iter().skip(1) {
                        self.expr(c, env);
                    }
                }
                for &c in &kids[1..] {
                    self.expr(c, env);
                }
            }
            Const | Doc => {
                if k == Doc {
                    if let Some(&first) = kids.first() {
                        self.expr(first, env);
                    }
                }
                let items = if k == Const { &kids[..] } else { kids.get(1..).unwrap_or(&[]) };
                for &c in items {
                    self.struct_item(c, env);
                }
            }
            Macrocall => {
                let e = if env.mode == Mode::Global { env.with(None, None, Some(Mode::None)) } else { env.clone() };
                self.macro_(f, &e);
            }
            _ => {
                if self.name_of(f).is_none() {
                    self.expr(f, env);
                }
            }
        }
    }

    fn type_decl(&mut self, n: usize, env: &Env, k: &str) {
        let kids = self.kids(n);
        let Some(&sig) = kids.first() else { return };
        if env.mode == Mode::Global {
            if let Some(name) = self.type_name(sig) {
                let def = self.add_def(env, "type", n, Some(name), None, Some(k));
                self.m.defs[def].supertype = self.supertype(sig);
            }
        }
        self.type_sig_sites(sig, env);
        for &c in &kids[1..] {
            self.expr(c, env);
        }
    }
}

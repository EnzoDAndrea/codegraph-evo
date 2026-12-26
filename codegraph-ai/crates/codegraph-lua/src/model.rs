// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! functions, local variables,
//! field writes, the returned value and call sites of one Lua file, every identifier
//! resolved to its local declaration (byte offset of the declaring name) or to a global,
//! with Lua's block scoping. The cross-file resolution (modules through `require`, fields
//! of module tables) is in the server's `lua_bindings`.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Base {
    Local(usize),
    Global(String),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Path {
    pub base: Base,
    pub keys: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Binding {
    Local {
        pos: usize,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        assigned: bool,
    },
    Global {
        name: String,
    },
    Field {
        target: Option<Path>,
    },
    Anon,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Function {
    pub span: (usize, usize),
    pub line: usize,
    pub binding: Binding,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Init {
    None,
    Function { span: (usize, usize) },
    Table,
    Require { module: String },
    /// `local B = A` with `A` a local: B names A's value (A does not escape by it)
    Alias { pos: usize },
    /// `setmetatable(x, T)`: an object whose metatable is the local T
    Instance { pos: usize },
    /// `M.new(…)` / `M:new(…)`: the result of the function the path names
    Result {
        path: Path,
        /// the methods called on that result, one after the other
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        then: Vec<String>,
    },
    /// `local x = M.k`
    Member { path: Path },
    /// `local x = require("m").k`
    Field { module: String, key: String },
    /// the `self` of `function T:m()`, with the path of T
    Receiver { path: Path },
    Other,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Local {
    pub pos: usize,
    pub name: String,
    pub init: Init,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Write {
    pub target: Option<Path>,
    pub dynamic: bool,
    pub function: bool,
    /// Start of the function written, when the value is a function.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#fn: Option<usize>,
    pub span: (usize, usize),
    pub line: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Call {
    /// call, invoke, value (a function named, not called)
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callee: Option<Path>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receiver: Option<Path>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub span: (usize, usize),
    pub line: usize,
    /// Innermost function containing the call (index into `functions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<usize>,
    /// `require("m").f(…)` / `require("m"):f(…)`: the module whose value is indexed
    /// (`method` holds `f`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// `M.new():a():b()`: the path of the first call and the methods called on its result before this one
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<(Path, Vec<String>)>,
}

/// a class table: `X = Base:extend{…}` (`extend`), `X = setmetatable({…}, {__index =
/// B})` (`setmetatable`), `local X = {}` with `X.__index = …` (`index`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Class {
    pub name: String,
    /// The local declared (its offset), else a global of that name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pos: Option<usize>,
    pub kind: String,
    /// The parent class expression (`Base`, `__index = B`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<Path>,
    pub line: usize,
    pub end_line: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DynamicRequire {
    /// Literal prefix of a concatenated module name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    pub span: (usize, usize),
    /// The local initialized with it, if any.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "local")]
    pub local: Option<usize>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Model {
    pub functions: Vec<Function>,
    pub locals: Vec<Local>,
    pub writes: Vec<Write>,
    pub calls: Vec<Call>,
    pub reassigned: Vec<usize>,
    pub returns: Option<usize>,
    /// Locals used as values (not as the base of a field access, call or write).
    pub escapes: Vec<usize>,
    pub dynamic_requires: Vec<DynamicRequire>,
    /// the locals T with `T.__index = T`: their fields are the methods of the objects they are the
    /// metatable of; and the functions (by start) every `return` of which gives an object of one metatable T.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub self_index: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub factories: Vec<(usize, usize)>,
    /// the methods (by start) that return `self`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fluent: Vec<usize>,
    /// the locals given to `setmetatable`, with the local T of their metatable, and the fields a table gets in
    /// `setmetatable({ k = v }, T)`: a field of the object hides the method of its class.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<(usize, Option<usize>)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub object_fields: Vec<(usize, String)>,
    /// `M.k = l` and `{ k = l }` with l a local: the table l names is reached through M.k and leaves
    /// only with M, with a use of `M.k` as a value (`leaks`, `leaked_modules`) or with `M[x]` (`dynamic_reads`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stored: Vec<(Path, usize)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leaks: Vec<Path>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leaked_modules: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dynamic_reads: Vec<Path>,
    /// The file has a syntax error: Lua rejects it, it defines nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub syntax_error: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub classes: Vec<Class>,
    /// the module of every `require("m")` with a literal name, in source order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
}

struct Builder<'a> {
    src: &'a [u8],
    m: Model,
    /// Lexical scopes: name -> declaration offset.
    scopes: Vec<HashMap<String, usize>>,
    /// The file's last statement (`return M` there is the module's value).
    last: Option<usize>,
    /// Functions being walked (indices into `functions`).
    stack: Vec<usize>,
    /// the metatable T of a local given to `setmetatable(x, T)`, and what each function returns: a
    /// metatable, or a local that may have one.
    metatables: Vec<(usize, usize)>,
    returned: Vec<(usize, Option<Returned>)>,
}

#[derive(Clone, Copy)]
enum Returned {
    Metatable(usize),
    Local(usize),
}

pub fn analyze<'a>(root: Node<'a>, src: &'a [u8]) -> Model {
    if root.has_error() {
        return Model { syntax_error: true, ..Model::default() };
    }
    let mut b = Builder { src, m: Model::default(), scopes: vec![HashMap::new()], last: None, stack: Vec::new(), metatables: Vec::new(), returned: Vec::new() };
    let stmts = statements(root);
    b.last = stmts.last().map(|s| s.id());
    b.block(root);
    if let Some(last) = stmts.last() {
        if last.kd() == "return_statement" {
            let vals = child_kind(*last, "expression_list").map(named).unwrap_or_default();
            if vals.len() == 1 && vals[0].kd() == "identifier" {
                if let Base::Local(p) = b.resolve(vals[0]) {
                    b.m.returns = Some(p);
                }
            } else if vals.len() == 1 && b.unparen(vals[0]).kd() == "table_constructor" {
                // `return { k = v }`: the module's table has no name (`stmt` read its fields)
                b.m.returns = Some(b.unparen(vals[0]).start_byte());
            }
        }
    }
    // a `setmetatable` table is a class only when it receives methods in the file or is the
    // module's value (an instance, a weak table or a test object is not)
    b.factories();
    let Model { classes, writes, returns, .. } = &mut b.m;
    classes.retain(|c| {
        if c.kind != "setmetatable" {
            return true;
        }
        let base = match c.pos {
            Some(p) => Base::Local(p),
            None => Base::Global(c.name.clone()),
        };
        let returned = c.pos.is_some() && *returns == c.pos;
        returned || writes.iter().any(|w| w.function && w.target.as_ref().is_some_and(|t| t.base == base && t.keys.len() == 1))
    });
    b.m
}

/// tree-sitter-lua reads Lua 5.5 `global` declarations; elsewhere its anonymous `global`
/// token stands where Lua 5.4 has the name `global`.
fn is_global_keyword(n: Node) -> bool {
    n.kind() == "global"
        && n.parent().is_some_and(|p| matches!(p.kind(), "variable_declaration" | "function_declaration" | "implicit_variable_declaration"))
}

trait Kind {
    /// The node kind, `identifier` for the name `global`.
    fn kd(&self) -> &'static str;
}

impl Kind for Node<'_> {
    fn kd(&self) -> &'static str {
        if self.kind() == "global" && !is_global_keyword(*self) {
            "identifier"
        } else {
            self.kind()
        }
    }
}

fn named(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.children(&mut c)
        .filter(|c| (c.is_named() && c.kind() != "comment") || (c.kind() == "global" && !is_global_keyword(*c)))
        .collect()
}

fn child_kind<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    named(n).into_iter().find(|c| c.kd() == kind)
}

fn statements(block: Node) -> Vec<Node> {
    named(block).into_iter().filter(|c| c.kd() != "empty_statement").collect()
}

fn span(n: Node) -> (usize, usize) {
    (n.start_byte(), n.end_byte())
}

impl<'a> Builder<'a> {
    fn text(&self, n: Node) -> String {
        n.utf8_text(self.src).unwrap_or("").to_string()
    }

    fn line(&self, n: Node) -> usize {
        n.start_position().row + 1
    }

    fn resolve(&self, id: Node) -> Base {
        let name = self.text(id);
        for s in self.scopes.iter().rev() {
            if let Some(&p) = s.get(&name) {
                return Base::Local(p);
            }
        }
        Base::Global(name)
    }

    fn declare(&mut self, id: Node, init: Init) {
        let pos = id.start_byte();
        let name = self.text(id);
        self.scopes.last_mut().unwrap().insert(name.clone(), pos);
        self.m.locals.push(Local { pos, name, init });
    }

    /// Plain string literal content (no escapes): a static key or module name.
    fn string_value(&self, n: Node) -> Option<String> {
        if n.kd() != "string" {
            return None;
        }
        let content = child_kind(n, "string_content");
        let t = content.map(|c| self.text(c)).unwrap_or_default();
        if t.contains('\\') || named(n).iter().any(|c| c.kd() == "escape_sequence") {
            return None;
        }
        Some(t)
    }

    /// Identifier or static field chain.
    fn path(&self, n: Node) -> Option<Path> {
        match n.kd() {
            "identifier" => Some(Path { base: self.resolve(n), keys: Vec::new() }),
            "dot_index_expression" => {
                let mut p = self.path(n.child_by_field_name("table")?)?;
                p.keys.push(self.text(n.child_by_field_name("field")?));
                Some(p)
            }
            "bracket_index_expression" => {
                let key = self.string_value(n.child_by_field_name("field")?)?;
                let mut p = self.path(n.child_by_field_name("table")?)?;
                p.keys.push(key);
                Some(p)
            }
            "parenthesized_expression" => named(n).first().and_then(|c| self.path(*c)),
            _ => None,
        }
    }

    fn init_kind(&self, v: Option<Node<'a>>) -> Init {
        let Some(v) = v.map(|v| self.unparen(v)) else { return Init::None };
        match v.kd() {
            "function_definition" => Init::Function { span: span(v) },
            "table_constructor" => Init::Table,
            "function_call" => {
                let name = v.child_by_field_name("name");
                let args = v.child_by_field_name("arguments");
                if let (Some(name), Some(args)) = (name, args) {
                    if let Some(pos) = self.metatable(v) {
                        return Init::Instance { pos };
                    }
                    // a table with a parent (`setmetatable({…}, {__index = B})`) is a table
                    if self.with_parent(v) {
                        return Init::Table;
                    }
                    let called = match name.kd() {
                        "dot_index_expression" => self.path(name),
                        "method_index_expression" => name.child_by_field_name("table").and_then(|t| self.path(t)).zip(name.child_by_field_name("method"))
                            .map(|(mut p, m)| {
                                p.keys.push(self.text(m));
                                p
                            }),
                        _ => None,
                    };
                    if let Some(path) = called.filter(|p| matches!(p.base, Base::Local(_)) && !p.keys.is_empty()) {
                        return Init::Result { path, then: Vec::new() };
                    }
                    if let Some((path, then)) = self.chain(v) {
                        return Init::Result { path, then };
                    }
                    if name.kd() == "identifier" && self.text(name) == "require" && matches!(self.resolve(name), Base::Global(_)) {
                        let a = if args.kd() == "arguments" { named(args) } else { vec![args] };
                        if a.len() == 1 {
                            if let Some(m) = self.string_value(a[0]) {
                                return Init::Require { module: m };
                            }
                        }
                    }
                }
                Init::Other
            }
            "dot_index_expression" | "bracket_index_expression" => {
                if let Some(path) = self.path(v).filter(|p| matches!(p.base, Base::Local(_))) {
                    return Init::Member { path };
                }
                let key = v.child_by_field_name("field").and_then(|f| if v.kd() == "dot_index_expression" { Some(self.text(f)) } else { self.string_value(f) });
                match (v.child_by_field_name("table").and_then(|t| self.required(t)), key) {
                    (Some(module), Some(key)) => Init::Field { module, key },
                    _ => Init::Other,
                }
            }
            _ => Init::Other,
        }
    }

    /// `M.new(…):a(…)`: the path of the first call, and the methods called on what it returns.
    fn chain(&self, v: Node<'a>) -> Option<(Path, Vec<String>)> {
        let v = self.unparen(v);
        let name = v.child_by_field_name("name").filter(|_| v.kd() == "function_call")?;
        let table = name.child_by_field_name("table");
        match name.kd() {
            "dot_index_expression" => self.path(name).filter(|p| matches!(p.base, Base::Local(_))).map(|p| (p, Vec::new())),
            "method_index_expression" => {
                let method = self.text(name.child_by_field_name("method")?);
                match self.path(table?) {
                    Some(mut p) if matches!(p.base, Base::Local(_)) => {
                        p.keys.push(method);
                        Some((p, Vec::new()))
                    }
                    Some(_) => None,
                    None => {
                        let (path, mut then) = self.chain(table?)?;
                        then.push(method);
                        Some((path, then))
                    }
                }
            }
            _ => None,
        }
    }

    /// the fields of the constructor of a table that is the value of a local or of the module: they
    /// are written on it, as `T.k = v` does.
    fn constructor(&mut self, v: Node<'a>, owner: usize) {
        for field in named(v) {
            let key = field.child_by_field_name("name").and_then(|k| match k.kd() {
                "identifier" if !child_kind_tok(field, "[") => Some(self.text(k)),
                _ => self.string_value(k),
            }).filter(|k| !k.starts_with("__"));
            let (Some(key), Some(value)) = (key, field.child_by_field_name("value")) else {
                self.expr(field);
                continue;
            };
            let path = Path { base: Base::Local(owner), keys: vec![key] };
            let value = self.unparen(value);
            let function = value.kd() == "function_definition";
            // a constant is no function to call: a later assignment may give one
            if !matches!(value.kd(), "nil" | "true" | "false" | "number" | "string" | "table_constructor") {
                self.m.writes.push(Write { target: Some(path.clone()), dynamic: false, function, r#fn: function.then(|| value.start_byte()), span: span(field), line: self.line(field) });
            }
            self.store(path, value);
        }
    }

    /// The value of a static field: a local stays reachable through the field alone.
    fn store(&mut self, path: Path, value: Node<'a>) {
        match self.resolve(value) {
            Base::Local(l) if value.kd() == "identifier" && matches!(path.base, Base::Local(_)) && path.keys.last().is_some_and(|k| !k.starts_with("__")) => {
                self.value(value, "value");
                self.m.stored.push((path, l));
            }
            _ => self.expr(value),
        }
    }

    /// The arguments of a call of the global `setmetatable`.
    fn setmetatable(&self, v: Node<'a>) -> Option<(Node<'a>, Node<'a>)> {
        let name = v.child_by_field_name("name").filter(|n| v.kd() == "function_call" && n.kd() == "identifier")?;
        if self.text(name) != "setmetatable" || !matches!(self.resolve(name), Base::Global(_)) {
            return None;
        }
        let args = v.child_by_field_name("arguments").filter(|a| a.kd() == "arguments").map(named)?;
        let [object, meta] = args[..] else { return None };
        Some((self.unparen(object), self.unparen(meta)))
    }

    /// the local T of `setmetatable(x, T)`.
    fn metatable(&self, v: Node<'a>) -> Option<usize> {
        let (_, meta) = self.setmetatable(v)?;
        match self.resolve(meta) {
            Base::Local(p) if meta.kd() == "identifier" => Some(p),
            _ => None,
        }
    }

    /// `setmetatable({…}, {__index = B})`: reads fall back on the local B, writes stay in the table.
    fn with_parent(&self, v: Node<'a>) -> bool {
        self.setmetatable(v).is_some_and(|(object, meta)| object.kd() == "table_constructor" && self.plain_parent(meta))
    }

    /// A literal metatable whose `__index` is a local and that redirects no write.
    fn plain_parent(&self, meta: Node<'a>) -> bool {
        let keys: Vec<String> = if meta.kd() != "table_constructor" { return false } else {
            named(meta).into_iter().map(|f| f.child_by_field_name("name").map(|k| self.text(k)).unwrap_or_default()).collect()
        };
        keys.iter().all(|k| k.starts_with("__") && k != "__newindex" && k != "__metatable")
            && self.index_of(meta).is_some_and(|p| matches!(p.base, Base::Local(_)) && p.keys.is_empty())
    }

    /// the functions that return objects of one metatable only.
    fn factories(&mut self) {
        let once = |p: usize| !self.m.reassigned.contains(&p) && self.metatables.iter().filter(|(l, _)| *l == p).count() <= 1;
        let mut found: Vec<(usize, usize)> = Vec::new();
        for (i, f) in self.m.functions.iter().enumerate() {
            let mut all = self.returned.iter().filter(|(g, _)| *g == i).map(|(_, r)| match r {
                Some(Returned::Metatable(t)) => Some(*t),
                Some(Returned::Local(p)) if once(*p) => match self.m.locals.iter().find(|l| l.pos == *p).map(|l| &l.init) {
                    Some(Init::Instance { pos }) => Some(*pos),
                    Some(_) => self.metatables.iter().find(|(l, _)| l == p).map(|(_, t)| *t),
                    None => None,
                },
                _ => None,
            });
            if let Some(Some(t)) = all.next() {
                if all.all(|x| x == Some(t)) {
                    found.push((f.span.0, t));
                }
            }
        }
        self.m.factories = found;
        let own = |l: &usize| self.m.locals.iter().any(|x| x.pos == *l && matches!(x.init, Init::Receiver { .. })) && !self.m.reassigned.contains(l);
        self.m.fluent = self.m.functions.iter().enumerate().filter(|(i, _)| {
            let mut all = self.returned.iter().filter(|(g, _)| g == i).peekable();
            all.peek().is_some() && all.all(|(_, r)| matches!(r, Some(Returned::Local(l)) if own(l)))
        }).map(|(_, f)| f.span.0).collect();
    }

    fn unparen(&self, mut n: Node<'a>) -> Node<'a> {
        while n.kd() == "parenthesized_expression" {
            match named(n).first() {
                Some(c) => n = *c,
                None => break,
            }
        }
        n
    }

    fn block(&mut self, b: Node<'a>) {
        for s in statements(b) {
            self.stmt(s);
        }
    }

    fn scoped_block(&mut self, b: Option<Node<'a>>) {
        self.scopes.push(HashMap::new());
        if let Some(b) = b {
            self.block(b);
        }
        self.scopes.pop();
    }

    fn function(&mut self, f: Node<'a>, binding: Binding, implicit_self: Option<usize>) {
        let fspan = if f.kd() == "function_declaration" {
            // From the `function` keyword (a local function's node starts at `local`).
            let mut c = f.walk();
            let kw = f.children(&mut c).find(|c| c.kd() == "function").map(|c| c.start_byte()).unwrap_or(f.start_byte());
            (kw, f.end_byte())
        } else {
            span(f)
        };
        // `self` is the table the method belongs to, or an object of it
        let receiver = match &binding {
            Binding::Field { target: Some(p) } if implicit_self.is_some() => {
                let mut path = p.clone();
                path.keys.pop();
                Init::Receiver { path }
            }
            _ => Init::None,
        };
        self.m.functions.push(Function { span: fspan, line: self.line(f), binding });
        self.stack.push(self.m.functions.len() - 1);
        self.scopes.push(HashMap::new());
        if let Some(p) = implicit_self {
            self.scopes.last_mut().unwrap().insert("self".into(), p);
            self.m.locals.push(Local { pos: p, name: "self".into(), init: receiver });
        }
        if let Some(ps) = f.child_by_field_name("parameters") {
            for p in named(ps) {
                if p.kd() == "identifier" {
                    self.declare(p, Init::None);
                }
            }
        }
        if let Some(body) = f.child_by_field_name("body") {
            self.block(body);
        }
        self.scopes.pop();
        self.stack.pop();
    }

    fn stmt(&mut self, s: Node<'a>) {
        match s.kd() {
            "variable_declaration" => {
                let Some(assign) = child_kind(s, "assignment_statement") else {
                    // `local a, b` without values
                    if let Some(vl) = child_kind(s, "variable_list") {
                        for id in named(vl) {
                            if id.kd() == "identifier" {
                                self.declare(id, Init::None);
                            }
                        }
                    }
                    return;
                };
                let lhs: Vec<Node> = child_kind(assign, "variable_list").map(named).unwrap_or_default().into_iter().filter(|c| c.kd() == "identifier").collect();
                let rhs: Vec<Node> = child_kind(assign, "expression_list").map(named).unwrap_or_default();
                let fn_count = self.m.functions.len();
                // the parent is read in the scope before the declaration
                let classes: Vec<Option<(String, Option<Path>)>> = lhs.iter().enumerate().map(|(i, _)| rhs.get(i).and_then(|v| self.class_value(*v))).collect();
                // one value per name, a bare local on the right is an alias, not an escape
                let aliases: Vec<Option<usize>> = rhs
                    .iter()
                    .map(|v| {
                        let v = self.unparen(*v);
                        match (lhs.len() == rhs.len() && v.kd() == "identifier", self.resolve(v)) {
                            (true, Base::Local(p)) => Some(p),
                            _ => None,
                        }
                    })
                    .collect();
                for (i, &e) in rhs.iter().enumerate() {
                    let v = self.unparen(e);
                    if aliases[i].is_some() {
                        continue;
                    }
                    if lhs.len() == rhs.len() && v.kd() == "table_constructor" {
                        self.constructor(v, lhs[i].start_byte());
                    } else if lhs.len() == rhs.len() && matches!(self.init_kind(Some(v)), Init::Member { .. } | Init::Field { .. }) {
                        // the local names what the field holds
                        self.base(v);
                    } else {
                        self.expr(e);
                    }
                }
                for (i, &id) in lhs.iter().enumerate() {
                    if let (Some((kind, base)), Some(v)) = (classes[i].clone(), rhs.get(i)) {
                        let name = self.text(id);
                        self.m.classes.push(Class { name, pos: Some(id.start_byte()), kind, base, line: self.line(id), end_line: v.end_position().row + 1 });
                    }
                    let v = rhs.get(i).copied();
                    if let Some(v) = v {
                        let vv = self.unparen(v);
                        if vv.kd() == "function_definition" {
                            let fs = span(vv);
                            if let Some(f) = self.m.functions[fn_count..].iter_mut().rev().find(|f| f.span.0 == fs.0) {
                                f.binding = Binding::Local { pos: id.start_byte(), assigned: false };
                            }
                        }
                    }
                    let init = if i >= rhs.len() {
                        match rhs.last().map(|l| self.unparen(*l).kd()) {
                            Some("function_call") | Some("vararg_expression") => Init::Other,
                            _ => Init::None,
                        }
                    } else if let Some(p) = aliases[i] {
                        Init::Alias { pos: p }
                    } else {
                        self.init_kind(v)
                    };
                    self.declare(id, init);
                    if rhs.len() == lhs.len() {
                        if let Some(v) = v.map(|v| self.unparen(v)) {
                            let vs = span(v);
                            if let Some(d) = self.m.dynamic_requires.iter_mut().find(|d| d.span == vs) {
                                d.local = Some(id.start_byte());
                            }
                        }
                    }
                }
            }
            "function_declaration" if child_kind_tok(s, "local") => {
                let Some(id) = s.child_by_field_name("name") else { return };
                let pos = id.start_byte();
                let init = Init::Function { span: { let mut c = s.walk(); let kw = s.children(&mut c).find(|c| c.kd() == "function").map(|c| c.start_byte()).unwrap_or(s.start_byte()); (kw, s.end_byte()) } };
                self.declare(id, init);
                self.function(s, Binding::Local { pos, assigned: false }, None);
            }
            "function_declaration" => {
                let Some(name) = s.child_by_field_name("name") else { return };
                match name.kd() {
                    "identifier" => {
                        let b = match self.resolve(name) {
                            Base::Local(p) => {
                                self.m.reassigned.push(p);
                                Binding::Local { pos: p, assigned: true }
                            }
                            Base::Global(g) => Binding::Global { name: g },
                        };
                        self.function(s, b, None);
                    }
                    "dot_index_expression" | "method_index_expression" => {
                        let (target, implicit) = if name.kd() == "method_index_expression" {
                            let table = name.child_by_field_name("table");
                            let method = name.child_by_field_name("method");
                            let colon = {
                                let mut c = name.walk();
                                let found = name.children(&mut c).find(|c| c.kd() == ":").map(|c| c.start_byte());
                                found
                            };
                            let p = table.and_then(|t| self.path(t)).zip(method).map(|(mut p, m)| {
                                p.keys.push(self.text(m));
                                p
                            });
                            (p, colon)
                        } else {
                            (self.path(name), None)
                        };
                        let base = if name.kd() == "method_index_expression" { name.child_by_field_name("table") } else { name.child_by_field_name("table") };
                        let wspan = span(name);
                        let fn_start = {
                            let mut c = s.walk();
                            let found = s.children(&mut c).find(|c| c.kd() == "function").map(|c| c.start_byte());
                            found
                        };
                        self.m.writes.push(Write { target: target.clone(), dynamic: false, function: true, r#fn: fn_start, span: wspan, line: self.line(name) });
                        let _ = base;
                        self.function(s, Binding::Field { target }, implicit);
                    }
                    _ => self.function(s, Binding::Anon, None),
                }
            }
            "assignment_statement" => {
                let lhs: Vec<Node> = child_kind(s, "variable_list").map(named).unwrap_or_default();
                let rhs: Vec<Node> = child_kind(s, "expression_list").map(named).unwrap_or_default();
                // Lua evaluates the right side before assigning; the oracle (luacheck) scans
                // the right side first too, except functions bound to a target.
                // value i goes to name i, extra values are discarded
                for (i, &target) in lhs.iter().enumerate() {
                    let v = rhs.get(i).map(|v| self.unparen(*v));
                    let is_fn = v.is_some_and(|v| v.kd() == "function_definition");
                    match target.kd() {
                        "identifier" => {
                            let b = self.resolve(target);
                            // `X = Base:extend{…}`
                            if let Some((kind, base)) = v.and_then(|v| self.class_value(v)) {
                                let pos = match &b {
                                    Base::Local(p) => Some(*p),
                                    Base::Global(_) => None,
                                };
                                if !pos.is_some_and(|p| self.m.classes.iter().any(|c| c.pos == Some(p))) {
                                    let end_line = v.map(|v| v.end_position().row + 1).unwrap_or(self.line(target));
                                    self.m.classes.push(Class { name: self.text(target), pos, kind, base, line: self.line(target), end_line });
                                }
                            }
                            if let Base::Local(p) = &b {
                                self.m.reassigned.push(*p);
                            }
                            if is_fn {
                                let binding = match b {
                                    Base::Local(p) => Binding::Local { pos: p, assigned: true },
                                    Base::Global(g) => Binding::Global { name: g },
                                };
                                self.function(v.unwrap(), binding, None);
                            } else if let Some(v) = rhs.get(i) {
                                self.expr(*v);
                            }
                        }
                        _ => {
                            if let Some(t) = target.child_by_field_name("table") {
                                self.base(t);
                            }
                            if target.kd() == "bracket_index_expression" {
                                if let Some(k) = target.child_by_field_name("field") {
                                    if self.string_value(k).is_none() {
                                        self.expr(k);
                                    }
                                }
                            }
                            let p = self.path(target);
                            // `X.__index = …` makes the table local X a class
                            if let Some(Path { base: Base::Local(pos), keys }) = &p {
                                if keys.len() == 1 && keys[0] == "__index" {
                                    self.table_class(*pos, "index", None);
                                }
                            }
                            let dynamic = p.is_none();
                            let tp = p.clone().or_else(|| target.child_by_field_name("table").and_then(|t| self.path(t)));
                            let fn_start = if is_fn { v.map(|v| v.start_byte()) } else { None };
                            self.m.writes.push(Write { target: tp, dynamic, function: is_fn, r#fn: fn_start, span: span(target), line: self.line(target) });
                            if is_fn {
                                self.function(v.unwrap(), Binding::Field { target: p }, None);
                            } else if let Some(v) = rhs.get(i) {
                                // `T.__index = T` hands T to itself alone
                                let own = match (&p, self.resolve(self.unparen(*v))) {
                                    (Some(Path { base: Base::Local(a), keys }), Base::Local(b)) if self.unparen(*v).kd() == "identifier" => *a == b && *keys == ["__index"],
                                    _ => false,
                                };
                                match &p {
                                    Some(Path { base: Base::Local(a), .. }) if own => self.m.self_index.push(*a),
                                    Some(p) => {
                                        let value = self.unparen(*v);
                                        self.store(p.clone(), value);
                                    }
                                    None => self.expr(*v),
                                }
                            }
                        }
                    }
                }
                for v in rhs.iter().skip(lhs.len()) {
                    self.expr(*v);
                }
            }
            "do_statement" => self.scoped_block(s.child_by_field_name("body")),
            "while_statement" => {
                if let Some(c) = s.child_by_field_name("condition") {
                    self.expr(c);
                }
                self.scoped_block(s.child_by_field_name("body"));
            }
            "repeat_statement" => {
                // `until` sees the block's locals
                self.scopes.push(HashMap::new());
                if let Some(b) = s.child_by_field_name("body") {
                    self.block(b);
                }
                if let Some(c) = s.child_by_field_name("condition") {
                    self.expr(c);
                }
                self.scopes.pop();
            }
            "if_statement" => {
                for c in named(s) {
                    match c.kd() {
                        "block" => self.scoped_block(Some(c)),
                        "elseif_statement" | "else_statement" => {
                            if let Some(cond) = c.child_by_field_name("condition") {
                                self.expr(cond);
                            }
                            self.scoped_block(c.child_by_field_name("consequence").or_else(|| c.child_by_field_name("body")));
                        }
                        _ => self.expr(c),
                    }
                }
            }
            "for_statement" => {
                let clause = s.child_by_field_name("clause");
                let mut vars = Vec::new();
                if let Some(cl) = clause {
                    match cl.kd() {
                        "for_numeric_clause" => {
                            for f in ["start", "end", "step"] {
                                if let Some(e) = cl.child_by_field_name(f) {
                                    self.expr(e);
                                }
                            }
                            if let Some(n) = cl.child_by_field_name("name") {
                                vars.push(n);
                            }
                        }
                        _ => {
                            if let Some(el) = child_kind(cl, "expression_list") {
                                for e in named(el) {
                                    self.expr(e);
                                }
                            }
                            if let Some(vl) = child_kind(cl, "variable_list") {
                                vars.extend(named(vl).into_iter().filter(|v| v.kd() == "identifier"));
                            }
                        }
                    }
                }
                self.scopes.push(HashMap::new());
                for v in vars {
                    self.declare(v, Init::None);
                }
                if let Some(b) = s.child_by_field_name("body") {
                    self.block(b);
                }
                self.scopes.pop();
            }
            "return_statement" => {
                let vals = child_kind(s, "expression_list").map(named).unwrap_or_default();
                if Some(s.id()) == self.last && vals.len() == 1 && self.unparen(vals[0]).kd() == "identifier" {
                    return; // the module's value
                }
                if Some(s.id()) == self.last && vals.len() == 1 && self.unparen(vals[0]).kd() == "table_constructor" {
                    let v = self.unparen(vals[0]);
                    let pos = v.start_byte();
                    self.m.locals.push(Local { pos, name: String::new(), init: Init::Table });
                    self.constructor(v, pos);
                    return;
                }
                if let Some(f) = self.stack.last().copied() {
                    let value = match vals[..] {
                        [v] => {
                            let v = self.unparen(v);
                            match (self.metatable(v), self.resolve(v)) {
                                (Some(t), _) => Some(Returned::Metatable(t)),
                                (None, Base::Local(p)) if v.kd() == "identifier" => Some(Returned::Local(p)),
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    self.returned.push((f, value));
                }
                for e in vals {
                    self.expr(e);
                }
            }
            "function_call" => self.call(s),
            "goto_statement" | "label_statement" | "break_statement" => {}
            _ => self.expr(s),
        }
    }

    fn call(&mut self, n: Node<'a>) {
        let name = n.child_by_field_name("name");
        let mut c = Call { kind: "call".into(), callee: None, receiver: None, method: None, span: span(n), line: self.line(n), caller: self.stack.last().copied(), module: None, of: None };
        if let Some(name) = name {
            if name.kd() == "method_index_expression" {
                c.kind = "invoke".into();
                c.method = name.child_by_field_name("method").map(|m| self.text(m));
                let t = name.child_by_field_name("table");
                c.receiver = t.and_then(|t| self.path(t));
                // `require("m"):f(…)`
                if c.receiver.is_none() {
                    c.module = t.and_then(|t| self.required(t));
                    c.of = t.filter(|_| c.module.is_none()).and_then(|t| self.chain(t));
                }
                if let Some(t) = t {
                    self.base(t);
                }
            } else {
                c.callee = self.path(name);
                // `require("m").f(…)`: a site named `f` of the module's value
                if c.callee.is_none() && name.kd() == "dot_index_expression" {
                    if let Some(module) = name.child_by_field_name("table").and_then(|t| self.required(t)) {
                        c.module = Some(module);
                        c.method = name.child_by_field_name("field").map(|f| self.text(f));
                    }
                }
                self.base(name);
            }
        }
        // every literal `require("m")` is an import of the file
        if let Some(module) = self.required(n) {
            self.m.requires.push(module);
        }
        // `setmetatable(X, {__index = B})` on a table local X makes it a class
        if name.is_some_and(|f| f.kd() == "identifier" && self.text(f) == "setmetatable" && matches!(self.resolve(f), Base::Global(_))) {
            let args = n.child_by_field_name("arguments").filter(|a| a.kd() == "arguments").map(named).unwrap_or_default();
            if let (Some(first), Some(meta)) = (args.first().map(|a| self.unparen(*a)), args.get(1)) {
                if first.kd() == "identifier" {
                    if let Base::Local(pos) = self.resolve(first) {
                        let base = self.index_of(*meta);
                        self.table_class(pos, "setmetatable", base);
                    }
                }
            }
        }
        let dynamic = name.filter(|n| n.kd() == "identifier" && self.text(*n) == "require" && matches!(self.resolve(*n), Base::Global(_)));
        if dynamic.is_some() {
            let args: Vec<Node> = match n.child_by_field_name("arguments") {
                Some(a) if a.kd() == "arguments" => named(a),
                Some(a) => vec![a],
                None => Vec::new(),
            };
            if args.len() == 1 && self.unparen(args[0]).kd() != "string" {
                let arg = self.unparen(args[0]);
                let mut a = arg;
                while a.kd() == "binary_expression" && a.child_by_field_name("operator").is_some_and(|o| self.text(o) == "..") {
                    match a.child_by_field_name("left") {
                        Some(l) => a = self.unparen(l),
                        None => break,
                    }
                }
                let prefix = if a.id() != arg.id() { self.string_value(a) } else { None };
                self.m.dynamic_requires.push(DynamicRequire { prefix, span: span(n), local: None });
            }
        }
        if let Some(args) = n.child_by_field_name("arguments") {
            if let Some((object, meta)) = self.setmetatable(n) {
                // the metatable of an object, and the parent a literal metatable names, are read by
                // the object's lookups and never written: they do not escape
                let local = |b: &Self, x: Node<'a>| match b.resolve(x) {
                    Base::Local(p) if x.kd() == "identifier" => Some(p),
                    _ => None,
                };
                if let (Some(o), Some(t)) = (local(self, object), local(self, meta)) {
                    self.metatables.push((o, t));
                }
                if let Some(o) = local(self, object) {
                    let entry = (o, local(self, meta));
                    self.m.objects.push(entry);
                }
                if let Some(t) = local(self, meta).filter(|_| object.kd() == "table_constructor") {
                    for field in named(object) {
                        let key = field.child_by_field_name("name").and_then(|k| match k.kd() {
                            "identifier" if !child_kind_tok(field, "[") => Some(self.text(k)),
                            _ => self.string_value(k),
                        });
                        self.m.object_fields.extend(key.map(|k| (t, k)));
                    }
                }
                let plain = self.plain_parent(meta);
                if local(self, object).is_none() || !plain {
                    self.expr(object);
                }
                if plain {
                    for f in named(meta) {
                        if f.child_by_field_name("name").map(|k| self.text(k)).as_deref() != Some("__index") {
                            self.expr(f);
                        }
                    }
                } else if local(self, meta).is_none() {
                    self.expr(meta);
                }
            } else if args.kd() == "arguments" {
                // `pcall(f, …)` calls f
                let protected = name.is_some_and(|f| f.kd() == "identifier" && matches!(self.text(f).as_str(), "pcall" | "xpcall") && matches!(self.resolve(f), Base::Global(_)));
                for (i, a) in named(args).into_iter().enumerate() {
                    let sites = self.m.calls.len();
                    self.expr(a);
                    if protected && i == 0 {
                        if let Some(site) = self.m.calls.get_mut(sites).filter(|c| c.kind == "value" && c.span == span(a)) {
                            site.kind = "call".into();
                        }
                    }
                }
            } else {
                self.expr(args);
            }
        }
        self.m.calls.push(c);
    }

    /// `require("m")` (the global `require`, one literal argument): m.
    fn required(&self, n: Node) -> Option<String> {
        let n = self.unparen(n);
        if n.kd() != "function_call" {
            return None;
        }
        let f = n.child_by_field_name("name")?;
        if f.kd() != "identifier" || self.text(f) != "require" || !matches!(self.resolve(f), Base::Global(_)) {
            return None;
        }
        let args = n.child_by_field_name("arguments")?;
        let a = if args.kd() == "arguments" { named(args) } else { vec![args] };
        match a.as_slice() {
            [one] => self.string_value(*one),
            _ => None,
        }
    }

    /// The `__index` of a metatable constructor `{__index = B}`.
    fn index_of(&self, meta: Node) -> Option<Path> {
        let meta = self.unparen(meta);
        if meta.kd() != "table_constructor" {
            return None;
        }
        named(meta).into_iter().filter(|f| f.kd() == "field").find_map(|f| {
            f.child_by_field_name("name").filter(|k| k.kd() == "identifier" && self.text(*k) == "__index")?;
            self.path(f.child_by_field_name("value")?)
        })
    }

    /// a class value: `B:extend{…}` / `B:extend(…)` (kind `extend`, parent B),
    /// `setmetatable({…}, M)` (kind `setmetatable`, parent the `__index` of a literal M).
    fn class_value(&self, v: Node) -> Option<(String, Option<Path>)> {
        // (inside a function the value is an object made at run time, `setmetatable({}, self)`)
        if !self.stack.is_empty() {
            return None;
        }
        let v = self.unparen(v);
        if v.kd() != "function_call" {
            return None;
        }
        let name = v.child_by_field_name("name")?;
        if name.kd() == "method_index_expression" {
            let method = name.child_by_field_name("method")?;
            if self.text(method) != "extend" {
                return None;
            }
            let base = name.child_by_field_name("table").and_then(|t| self.path(t));
            return Some(("extend".to_owned(), base));
        }
        if name.kd() == "identifier" && self.text(name) == "setmetatable" && matches!(self.resolve(name), Base::Global(_)) {
            let a = v.child_by_field_name("arguments").filter(|a| a.kd() == "arguments").map(named).unwrap_or_default();
            if a.first().is_some_and(|f| self.unparen(*f).kd() == "table_constructor") {
                return Some(("setmetatable".to_owned(), a.get(1).and_then(|m| self.index_of(*m))));
            }
        }
        None
    }

    /// A table local (`local X = {}`) made a class by a later statement.
    fn table_class(&mut self, pos: usize, kind: &str, base: Option<Path>) {
        if !self.stack.is_empty() || self.m.classes.iter().any(|c| c.pos == Some(pos)) {
            return;
        }
        let Some(local) = self.m.locals.iter().find(|l| l.pos == pos) else { return };
        if local.init != Init::Table {
            return;
        }
        let name = local.name.clone();
        let line = self.src[..pos.min(self.src.len())].iter().filter(|b| **b == b'\n').count() + 1;
        self.m.classes.push(Class { name, pos: Some(pos), kind: kind.to_owned(), base, line, end_line: line });
    }

    /// The base of a call, a method call, a field read or a field write: an identifier
    /// there does not let the value escape.
    fn base(&mut self, n: Node<'a>) {
        let n = self.unparen(n);
        match n.kd() {
            "identifier" => {}
            "dot_index_expression" | "bracket_index_expression" => {
                if let Some(t) = n.child_by_field_name("table") {
                    self.base(t);
                }
                if n.kd() == "bracket_index_expression" {
                    if let Some(k) = n.child_by_field_name("field") {
                        if self.string_value(k).is_none() {
                            self.m.dynamic_reads.extend(n.child_by_field_name("table").and_then(|t| self.path(t)));
                            self.expr(k);
                        }
                    }
                }
            }
            _ => self.expr(n),
        }
    }

    /// a local or a field used as a value: a reference when a function is what it names.
    fn value(&mut self, n: Node<'a>, kind: &str) {
        if let Some(path) = self.path(n).filter(|p| matches!(p.base, Base::Local(_))) {
            let data = path.keys.is_empty() && self.m.locals.iter().any(|l| Base::Local(l.pos) == path.base
                && matches!(l.init, Init::None | Init::Table | Init::Require { .. } | Init::Instance { .. } | Init::Result { .. } | Init::Receiver { .. } | Init::Other));
            if !data {
                self.m.calls.push(Call { kind: kind.into(), callee: Some(path), receiver: None, method: None, span: span(n), line: self.line(n), caller: self.stack.last().copied(), module: None, of: None });
            }
        }
    }

    fn expr(&mut self, n: Node<'a>) {
        if matches!(n.kd(), "identifier" | "dot_index_expression") {
            self.value(n, "value");
        }
        match n.kd() {
            "function_call" => self.call(n),
            "function_definition" => self.function(n, Binding::Anon, None),
            "identifier" => {
                if let Base::Local(p) = self.resolve(n) {
                    self.m.escapes.push(p);
                }
            }
            "string" | "number" | "nil" | "true" | "false" | "vararg_expression" => {}
            // a value only tested never leaves: the left operand of `and` (`A and B` is B
            // when A is a table), both sides of a comparison and the operand of `not` (results are booleans or B)
            "binary_expression" | "unary_expression" => {
                let op = n.child_by_field_name("operator").map(|o| self.text(o)).unwrap_or_default();
                let tested: Vec<Node> = match (n.kd(), op.as_str()) {
                    ("binary_expression", "and") => n.child_by_field_name("left").into_iter().collect(),
                    ("binary_expression", "==" | "~=" | "<" | ">" | "<=" | ">=") => named(n),
                    ("unary_expression", "not") => named(n),
                    _ => Vec::new(),
                };
                for c in named(n) {
                    if c.kd() == "identifier" && tested.iter().any(|t| t.id() == c.id()) {
                        continue;
                    }
                    self.expr(c);
                }
            }
            "dot_index_expression" | "bracket_index_expression" => {
                match self.init_kind(Some(n)) {
                    Init::Member { path } => self.m.leaks.push(path),
                    Init::Field { module, key } => self.m.leaked_modules.push((module, key)),
                    _ => {}
                }
                self.base(n);
            }
            "field" => {
                // `{name = v}`: the name is a key, not a variable (`{[k] = v}`: an expression)
                let bracketed = child_kind_tok(n, "[");
                let key = n.child_by_field_name("name").filter(|k| k.kd() == "identifier" && !bracketed);
                for c in named(n) {
                    if Some(c.id()) != key.map(|k| k.id()) {
                        self.expr(c);
                    }
                }
            }
            _ => {
                for c in named(n) {
                    self.expr(c);
                }
            }
        }
    }
}

fn child_kind_tok(n: Node, kind: &str) -> bool {
    let mut c = n.walk();
    let found = n.children(&mut c).any(|c| c.kd() == kind);
    found
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! written types, calls and their results; the collections, promises and iterators of the
//! languages' own libraries. Only what their documentation fixes is listed: any other library value is `Foreign`.
use super::eval::*;
use super::ir::*;
use std::rc::Rc;

/// The last segment of a library name, when it belongs to the language or its typing modules.
fn known(name: &str) -> Option<&str> {
    match name.rsplit_once('.') {
        None => Some(name),
        Some((module, last)) => matches!(module, "builtins" | "typing" | "typing_extensions" | "collections" | "collections.abc" | "contextlib" | "asyncio" | "enum" | "abc" | "copy" | "dataclasses" | "functools" | "types"
            | "Array" | "Object" | "Promise").then_some(if matches!(module, "Array" | "Object" | "Promise") { name } else { last }),
    }
}

/// names the classes of libraries often declare. Under a base or a wildcard import that is not read, such a
/// name is not linked; the list only opens calls.
pub(super) fn refused(name: &str, lang: Lang) -> bool {
    const SCRIPT: &[&str] = &["on", "once", "off", "emit", "addListener", "removeListener", "removeAllListeners", "addEventListener", "removeEventListener",
        "dispatchEvent", "push", "map", "filter", "forEach", "has", "set", "delete", "then", "catch", "finally", "next", "pipe", "end", "destroy", "send", "connect",
        "disconnect", "init", "render", "setState", "forceUpdate", "remove", "append", "toString", "toJSON", "valueOf"];
    static LIBRARY: std::sync::OnceLock<std::collections::HashSet<&'static str>> = std::sync::OnceLock::new();
    name.starts_with("__") || lang != Lang::Python && SCRIPT.contains(&name)
        || LIBRARY.get_or_init(|| super::python_bases::BASES.iter().flat_map(|(_, members)| members.split_whitespace()).collect()).contains(name)
}

/// Members of JavaScript strings, numbers, booleans and symbols.
pub(super) fn of_primitives(name: &str) -> bool {
    const NAMES: &[&str] = &["at", "charAt", "charCodeAt", "codePointAt", "concat", "description", "endsWith", "includes", "indexOf", "isWellFormed", "lastIndexOf",
        "length", "localeCompare", "match", "matchAll", "normalize", "padEnd", "padStart", "repeat", "replace", "replaceAll", "search", "slice", "split", "startsWith",
        "substr", "substring", "toExponential", "toFixed", "toLocaleLowerCase", "toLocaleString", "toLocaleUpperCase", "toLowerCase", "toPrecision", "toString",
        "toUpperCase", "toWellFormed", "trim", "trimEnd", "trimStart", "valueOf"];
    NAMES.contains(&name)
}

/// The same for the functions a wildcard import often brings: those of the numeric and plotting libraries, many of them named as
/// a builtin.
pub(super) fn refused_star(name: &str) -> bool {
    const NAMES: &[&str] = &["abs", "all", "any", "append", "arange", "array", "average", "bool", "clip", "complex", "concatenate", "copy", "cos", "cross", "diff",
        "divmod", "dot", "draw", "dtype", "empty", "exp", "figure", "filter", "float", "floor", "hash", "hex", "hist", "input", "insert", "int", "inv", "iter", "len",
        "linspace", "load", "log", "max", "mean", "median", "min", "norm", "ones", "open", "pi", "plot", "pow", "prod", "product", "random", "range", "repeat",
        "reshape", "rint", "roll", "round", "save", "show", "sin", "sleep", "sort", "sorted", "split", "sqrt", "stack", "start", "stop", "std", "str", "sum", "tan",
        "test", "tile", "title", "trace", "type", "unique", "var", "where", "zeros", "zip"];
    name.starts_with("__") || NAMES.contains(&name)
}

/// Whether `from module import *` brings the name from the Python standard library; `None` for a module that is not known.
pub(super) fn library_star(module: &str, name: &str) -> Option<bool> {
    let all = super::python_names::MODULES;
    let at = all.binary_search_by(|(m, _)| (*m).cmp(module)).ok()?;
    Some(all[at].1.split_whitespace().any(|n| n == name))
}

/// Whether a class of the library declares a member; `None` when its members are not known.
fn declared_by(base: &str, name: &str) -> Option<bool> {
    if let Some((_, members)) = super::python_bases::BASES.iter().find(|(b, _)| *b == base) {
        return Some(members.split_whitespace().any(|m| m == name));
    }
    let last = known(base)?;
    // what these classes write themselves; `object` comes last whatever the place it is written at
    match last {
        "object" | "ABC" => return Some(false),
        "Generic" => return Some(matches!(name, "__class_getitem__" | "__init_subclass__")),
        "Protocol" => return Some(matches!(name, "__class_getitem__" | "__init_subclass__" | "__init__")),
        _ => {}
    }
    if is_enum(base) {
        return Some(matches!(name, "name" | "value") || name.starts_with('_'));
    }
    if base.starts_with("builtins.") && (last.ends_with("Error") || last.ends_with("Exception")) {
        return Some(matches!(name, "args" | "with_traceback" | "add_note" | "errno" | "strerror" | "filename") || name.starts_with("__"));
    }
    (base == "Error").then(|| matches!(name, "name" | "message" | "stack" | "cause" | "toString"))
}

pub(super) fn is_enum(base: &str) -> bool {
    matches!(base, "enum.Enum" | "enum.IntEnum" | "enum.StrEnum" | "enum.Flag" | "enum.IntFlag")
}

/// The source does not tell the class of the value.
fn untold(v: &V) -> bool {
    match v {
        V::Blocked | V::Unknown | V::Foreign => true,
        V::Promise(e) => untold(e),
        V::Union(all) => all.iter().any(untold),
        _ => false,
    }
}

/// A type a comment gives is worth more than nothing.
fn documented(v: &V) -> bool {
    match v {
        V::Inst(_) => true,
        V::List(e) | V::Iter(e) | V::Promise(e) | V::Rec(e) => documented(e),
        V::Dict(_, e) => documented(e),
        V::Union(all) => all.iter().all(documented),
        _ => false,
    }
}

/// The callback methods of an array and what each parameter of the callback is.
fn array_callback(name: &str, item: &V, list: &V) -> Vec<V> {
    match name {
        "map" | "filter" | "forEach" | "find" | "findLast" | "findIndex" | "findLastIndex" | "some" | "every" | "flatMap" => vec![item.clone(), V::Prim, list.clone()],
        "sort" | "toSorted" => vec![item.clone(), item.clone()],
        "reduce" | "reduceRight" => vec![V::Blocked, item.clone(), V::Prim, list.clone()],
        _ => Vec::new(),
    }
}

/// A type alias: the file, the type, the parameters and their scope.
struct Alias {
    unit: Rc<Unit>,
    ty: TypeId,
    params: Vec<String>,
    scope: ScopeId,
}

impl Scripts<'_> {
    pub(super) fn ty(&self, u: &Rc<Unit>, t: TypeId, env: &Env) -> V {
        self.bounded(|| self.ty_inner(u, t, env))
    }

    fn ty_inner(&self, u: &Rc<Unit>, t: TypeId, env: &Env) -> V {
        match &u.types[t as usize] {
            T::Unknown => V::Unknown,
            T::Any => V::Blocked,
            T::Null => V::Null,
            T::Prim | T::Literal(_) | T::KeyOf(_) | T::Is(..) => V::Prim,
            T::Rec(item) => V::Rec(boxed(self.ty(u, *item, env))),
            T::Mapped(..) => V::Struct(u.clone(), t, env.clone()),
            T::Method(f) => V::Func(FuncRef { unit: u.clone(), id: *f, headers: Rc::new(Vec::new()), env: env.clone(), recv: None, direct: true }),
            T::Index(of, key) => {
                let v = self.ty(u, *of, env);
                self.indexed(u, &v, *key, env)
            }
            T::List(item) => V::List(boxed(self.ty(u, *item, env))),
            T::Tuple(items) => V::Tuple(items.iter().map(|i| self.ty(u, *i, env)).collect()),
            T::Union(items) => join(items.iter().map(|i| self.ty(u, *i, env)).collect()),
            T::All(items) => {
                let parts: Vec<V> = items.iter().map(|i| self.ty(u, *i, env)).collect();
                match &parts[..] {
                    [one] => one.clone(),
                    // `string & { brand: … }`
                    all if all.iter().any(|p| matches!(p, V::Prim)) => V::Prim,
                    _ => V::Both(parts),
                }
            }
            T::Func { params, ret } => {
                let params = params.iter().map(|p| self.ty(u, *p, env)).collect();
                V::Fn(Rc::new(params), boxed(self.ty(u, *ret, env)))
            }
            T::Object(_) => V::Struct(u.clone(), t, env.clone()),
            T::This(this) => self.this(u, *this, env),
            // the type of a function, not the function
            T::TypeOf(e) => self.signature(self.ex(u, *e, env)),
            T::Imported(module, path) => {
                let super::resolve::Found::File(mut file) = self.script_module(&u.path, module, Want::Type) else { return V::Unknown };
                let mut found = (V::Blocked, false);
                for (i, segment) in path.iter().enumerate() {
                    found = if i == 0 { self.exported(&file, segment, Want::Type) } else {
                        match &found.0 {
                            V::Module(Some(f), _) => {
                                file = f.clone();
                                self.exported(&file, segment, Want::Type)
                            }
                            V::Space(s, inner) => self.space_member(s, *inner, segment, Want::Type),
                            _ => (V::Blocked, false),
                        }
                    };
                }
                if found.1 { found.0 } else { self.instance_of(&found.0) }
            }
            T::Member(of, key) => {
                let v = self.ty(u, *of, env);
                self.signature(match &v {
                    V::List(_) | V::Tuple(_) => self.index(&v, key.parse().ok().map(Sel::At).as_ref(), u.lang),
                    v => self.attr(v, key),
                })
            }
            T::Name { path, args, scope, .. } => self.named_type(u, path, args, *scope, env),
        }
    }

    /// The names a key type stands for: `None` when it is not read, no names for all of them.
    pub(super) fn key_names(&self, u: &Rc<Unit>, key: TypeId, env: &Env, depth: usize) -> Option<Vec<String>> {
        if depth > 8 {
            return None;
        }
        match &u.types[key as usize] {
            T::Literal(name) => Some(vec![name.clone()]),
            T::KeyOf(of) => match self.ty(u, *of, env) {
                V::Rec(_) | V::List(_) | V::Tuple(_) => Some(Vec::new()),
                of => self.member_names(&of).filter(|names| !names.is_empty()),
            },
            T::Prim => Some(Vec::new()),
            T::Union(all) => {
                let mut names = Vec::new();
                for t in all {
                    let some = self.key_names(u, *t, env, depth + 1)?;
                    if some.is_empty() {
                        return Some(some);
                    }
                    names.extend(some);
                }
                Some(names)
            }
            T::Name { path, args, scope } => {
                let ([name], true) = (&path[..], args.is_empty()) else { return None };
                if let Some(V::Lit(name)) = env.as_ref().and_then(|e| e.types.iter().rev().find(|(n, _)| n == name)).map(|(_, v)| v) {
                    return Some(vec![name.to_string()]);
                }
                let owner = self.owner_type(u, *scope, name)?;
                if let [Bind { kind: B::TypeParam(bound, _), .. }] = &u.scopes[owner as usize].binds[name][..] {
                    return self.key_names(u, (*bound)?, env, depth + 1);
                }
                let Alias { unit, ty, params, .. } = self.alias_of(u, *scope, name, 0)?;
                if params.is_empty() { self.key_names(&unit, ty, &None, depth + 1) } else { None }
            }
            _ => None,
        }
    }

    /// The names of the members of a type.
    pub(super) fn member_names(&self, of: &V) -> Option<Vec<String>> {
        let mut names: Vec<String> = match of {
            V::Struct(s, t, env) => match &s.types[*t as usize] {
                T::Object(members) => members.keys().filter(|n| *n != super::ecma::CALLED).cloned().collect(),
                T::Mapped(_, Some(bound), _) => self.key_names(s, *bound, env, 0)?,
                _ => return None,
            },
            V::Both(parts) => {
                let mut names = Vec::new();
                for p in parts {
                    names.extend(self.member_names(p)?);
                }
                names
            }
            V::Object(s, o, _) if !s.objects[*o as usize].open => s.objects[*o as usize].props.keys().cloned().collect(),
            V::Inst(c) => {
                let mut names = Vec::new();
                for step in self.lineage(c) {
                    let Step::Class(k) = step else { return None };
                    names.extend(k.class().fields.iter().filter(|(_, all)| !all.iter().any(|f| f.is_static)).map(|(n, _)| n.clone()));
                    names.extend(k.class().methods.keys().filter(|n| *n != super::ecma::CALLED).cloned());
                }
                names
            }
            _ => return None,
        };
        names.sort_unstable();
        names.dedup();
        Some(names)
    }

    /// `T[K]` with several names or all: one of their types.
    fn indexed(&self, u: &Rc<Unit>, of: &V, key: TypeId, env: &Env) -> V {
        let Some(mut names) = self.key_names(u, key, env, 0) else { return V::Unknown };
        if names.is_empty() {
            names = match of {
                V::List(_) | V::Tuple(_) | V::Rec(_) => return self.signature(self.index(of, None, u.lang)),
                V::Prim | V::Foreign => return of.clone(),
                _ => match self.member_names(of) {
                    Some(names) => names,
                    None => return V::Unknown,
                },
            };
        }
        self.signature(join(names.iter().map(|name| self.attr(of, name)).collect()))
    }

    fn named_type(&self, u: &Rc<Unit>, path: &[String], args: &[TypeId], scope: ScopeId, env: &Env) -> V {
        let evaluated = || -> Vec<V> { args.iter().map(|a| self.ty(u, *a, env)).collect() };
        // a generic alias with its arguments; one left out is its default
        if let [name] = path {
            if let Some(alias) = self.generic_alias(u, scope, name, 0) {
                match self.with_defaults(&alias.unit, alias.scope, &alias.params, &evaluated) {
                    Some(types) => return self.ty(&alias.unit, alias.ty, &Some(Rc::new(EnvData { types, recv: None }))),
                    None if !args.is_empty() => return V::Blocked,
                    None => {}
                }
            }
        }
        let (mut v, mut alias) = self.name(u, scope, &path[0], None, Want::Type, env);
        for segment in &path[1..] {
            (v, alias) = match &v {
                V::Module(Some(file), _) if u.lang != Lang::Python => self.exported(file, segment, Want::Type),
                V::Space(s, inner) => self.space_member(s, *inner, segment, Want::Type),
                V::Module(Some(file), _) => match self.attr_in(u, &v, segment) {
                    m @ V::Module(..) => (m, false),
                    _ => self.exported(file, segment, Want::Type),
                },
                other => (self.attr_in(u, other, segment), false),
            };
        }
        if alias {
            return v;
        }
        match self.as_class(v) {
            V::Class(c) => V::Inst(ClassRef { args: Rc::new(self.class_arguments(&c, evaluated())), ..c }),
            V::Ext(name) => {
                if name.rsplit('.').next() == Some("Self") && u.lang == Lang::Python {
                    return self.self_type(u, scope, env);
                }
                let variadic = matches!(args, [_, last] if matches!(u.types[*last as usize], T::Unknown));
                self.library_type(&name, &evaluated(), variadic)
            }
            V::Foreign => V::Foreign,
            V::Prim => V::Prim,
            V::Unknown => V::Unknown,
            _ => V::Blocked,
        }
    }

    /// The type parameters with the arguments given, then their defaults; `None` when one has neither.
    fn with_defaults(&self, u: &Rc<Unit>, scope: ScopeId, params: &[String], given: &dyn Fn() -> Vec<V>) -> Option<Vec<(String, V)>> {
        let given = given();
        if given.len() > params.len() {
            return None;
        }
        let mut types: Vec<(String, V)> = params.iter().cloned().zip(given).collect();
        for name in &params[types.len()..] {
            let v = self.default_type(u, scope, name, &types)?;
            types.push((name.clone(), v));
        }
        Some(types)
    }

    /// The default of a type parameter, where the ones before it have these types.
    fn default_type(&self, u: &Rc<Unit>, scope: ScopeId, name: &str, before: &[(String, V)]) -> Option<V> {
        let [Bind { kind: B::TypeParam(_, Some(default)), .. }] = u.scopes[scope as usize].binds.get(name)?[..] else { return None };
        Some(self.ty(u, default, &Some(Rc::new(EnvData { types: before.to_vec(), recv: None }))))
    }

    /// The arguments of a class: those left out are the defaults, when they tell something.
    fn class_arguments(&self, c: &ClassRef, given: Vec<V>) -> Vec<V> {
        let params = &c.class().tparams;
        if c.unit.lang != Lang::TypeScript || given.len() >= params.len() {
            return given;
        }
        let first = given.len();
        let mut types: Vec<(String, V)> = params.iter().cloned().zip(given.iter().cloned()).collect();
        for name in &params[first..] {
            let v = self.default_type(&c.unit, c.class().scope, name, &types).unwrap_or(V::Blocked);
            types.push((name.clone(), v));
        }
        if types[first..].iter().all(|(_, v)| untold(v)) { given } else { types.into_iter().map(|(_, v)| v).collect() }
    }

    /// The generic type alias a name stands for, through imports and exports.
    fn generic_alias(&self, u: &Rc<Unit>, scope: ScopeId, name: &str, depth: usize) -> Option<Alias> {
        self.alias_of(u, scope, name, depth).filter(|a| !a.params.is_empty())
    }

    /// The type alias a name stands for.
    fn alias_of(&self, u: &Rc<Unit>, scope: ScopeId, name: &str, depth: usize) -> Option<Alias> {
        if depth > 8 || u.lang == Lang::Python {
            return None;
        }
        let owner = self.owner_type(u, scope, name)?;
        match &u.scopes[owner as usize].binds[name][..] {
            [Bind { kind: B::Alias { ty, params, scope }, .. }] => Some(Alias { unit: u.clone(), ty: *ty, params: params.clone(), scope: *scope }),
            [Bind { kind: B::Import { module, name: Some(imported) }, .. }] => {
                let mut open = vec![(u.path.clone(), module.clone(), imported.clone())];
                for _ in 0..16 {
                    let (from, module, name) = open.pop()?;
                    let super::resolve::Found::File(file) = self.script_module(&from, &module, Want::Type) else { continue };
                    let target = self.unit(&file)?;
                    match target.exports.get(&name).map(|e| &e[..]) {
                        Some([Export::Local(local)]) => return self.alias_of(&target, 0, local, depth + 1),
                        Some([Export::From(module, local)]) => open.push((file.to_string(), module.clone(), local.clone())),
                        Some(_) => return None,
                        None => open.extend(target.export_stars.iter().map(|m| (file.to_string(), m.clone(), name.clone()))),
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn owner_type(&self, u: &Unit, scope: ScopeId, name: &str) -> Option<ScopeId> {
        let mut at = Some(scope);
        while let Some(s) = at {
            if u.scopes[s as usize].binds.contains_key(name) {
                return Some(s);
            }
            at = u.scopes[s as usize].parent;
        }
        None
    }

    fn self_type(&self, u: &Rc<Unit>, scope: ScopeId, env: &Env) -> V {
        if let Some((_, v)) = env.as_ref().and_then(|e| e.recv.as_ref()) {
            return if let V::Class(c) = v { V::Inst(c.clone()) } else { v.clone() };
        }
        let mut at = Some(scope);
        while let Some(s) = at {
            if let ScopeKind::Class(c) = u.scopes[s as usize].kind {
                return self.this(u, This::Class(c, false), env);
            }
            at = u.scopes[s as usize].parent;
        }
        V::Blocked
    }

    /// The value of a type variable: the argument given for it, else its bound.
    pub(super) fn type_variable(&self, u: &Rc<Unit>, scope: ScopeId, name: &str, env: &Env) -> V {
        if let Some((_, v)) = env.as_ref().and_then(|e| e.types.iter().rev().find(|(n, _)| n == name)) {
            return if matches!(v, V::Lit(_)) { V::Prim } else { v.clone() };
        }
        let mut at = Some(scope);
        while let Some(s) = at {
            for b in u.scopes[s as usize].binds.get(name).into_iter().flatten() {
                match &b.kind {
                    B::TypeParam(Some(bound), _) => return self.ty(u, *bound, env),
                    B::Value { value: Some(e), .. } => {
                        // the bound, or one of the constraints
                        if let E::Call { targs, .. } = &u.expr(*e).kind {
                            if !targs.is_empty() {
                                return join(targs.iter().map(|t| self.ty(u, *t, env)).collect());
                            }
                        }
                    }
                    _ => {}
                }
                return V::Blocked;
            }
            at = u.scopes[s as usize].parent;
        }
        V::Blocked
    }

    /// The type a library name stands for.
    pub(super) fn library_type(&self, name: &str, args: &[V], variadic: bool) -> V {
        let arg = |i: usize| boxed(args.get(i).cloned().unwrap_or(V::Blocked));
        let Some(name) = known(name) else { return V::Foreign };
        match name {
            "list" | "List" | "set" | "Set" | "frozenset" | "FrozenSet" | "deque" | "Deque" | "Sequence" | "MutableSequence" | "Collection" | "AbstractSet" | "MutableSet"
            | "KeysView" | "ValuesView" | "Array" | "ReadonlyArray" | "ReadonlySet" | "WeakSet" | "ArrayLike" => V::List(arg(0)),
            "Iterator" | "Iterable" | "Generator" | "AsyncIterator" | "AsyncIterable" | "AsyncGenerator" | "Reversible" | "Container" | "IterableIterator" | "AsyncIterableIterator" => V::Iter(arg(0)),
            "dict" | "Dict" | "Mapping" | "MutableMapping" | "defaultdict" | "DefaultDict" | "OrderedDict" | "Map" | "ReadonlyMap" | "WeakMap" => V::Dict(arg(0), arg(1)),
            "Record" => V::Rec(arg(1)),
            "tuple" | "Tuple" if variadic => V::List(arg(0)),
            "tuple" | "Tuple" => if args.is_empty() { V::Blocked } else { V::Tuple(args.to_vec()) },
            "Optional" => join(vec![*arg(0), V::Null]),
            "Union" => join(args.to_vec()),
            "Awaitable" | "Future" | "Task" | "Promise" | "PromiseLike" => V::Promise(arg(0)),
            "Coroutine" => V::Promise(arg(2)),
            "ContextManager" | "AsyncContextManager" | "AbstractContextManager" | "AbstractAsyncContextManager" => V::Context(arg(0)),
            "Annotated" | "Final" | "ClassVar" | "Required" | "NotRequired" | "ReadOnly" | "Partial" | "Readonly" | "NonNullable" | "Pick" | "Omit" => {
                if args.is_empty() { V::Ext("typing.Final".into()) } else { *arg(0) }
            }
            "Awaited" => self.awaited(&arg(0), Lang::TypeScript),
            "InstanceType" => self.instance_of(&arg(0)),
            "Type" | "type" => match *arg(0) {
                V::Inst(c) => V::Class(c),
                _ => V::Blocked,
            },
            "Callable" => match (args.first(), args.get(1)) {
                (Some(V::Tuple(params)), Some(ret)) => V::Fn(Rc::new(params.clone()), boxed(ret.clone())),
                (Some(_), Some(ret)) => V::Fn(Rc::new(Vec::new()), boxed(ret.clone())),
                _ => V::Blocked,
            },
            "Any" | "object" | "Object" | "Function" => V::Blocked,
            "str" | "int" | "float" | "bool" | "bytes" | "complex" | "bytearray" | "None" | "Literal" | "LiteralString" | "NoReturn" | "Never" | "String" | "Number" | "Boolean" | "Uppercase" | "Lowercase" => V::Prim,
            "ReturnType" => match *arg(0) {
                V::Fn(_, ret) => *ret,
                _ => V::Prim,
            },
            _ => V::Foreign,
        }
    }

    /// whether a base outside the repository hides what the next ones declare: its members are known, or
    /// the name is one that library classes often declare. Any other name keeps the link the repository gives.
    pub(super) fn may_declare(&self, base: Option<&str>, name: &str, lang: Lang) -> bool {
        base.and_then(|b| declared_by(b, name)).unwrap_or_else(|| refused(name, lang))
    }

    /// Members a library base is known not to declare: the lookup goes on past it.
    pub(super) fn transparent(&self, base: &str, name: &str) -> bool {
        declared_by(base, name) == Some(false)
    }

    // ---- calls ----

    pub(super) fn call(&self, v: &V, u: &Rc<Unit>, args: &[Arg], targs: &[TypeId], env: &Env, at: Option<ExprId>) -> V {
        match v {
            // the result of a function a name holds is known; the call of the name itself is not linked
            V::Func(f) => self.result(f, u, args, targs, env),
            V::Class(c) if c.unit.lang == Lang::Python => self.construct(c, u, args, targs, env),
            V::Class(_) => V::Blocked,
            V::Inst(c) if c.unit.lang == Lang::Python => match self.attr(v, "__call__") {
                V::Func(f) => self.result(&f, u, args, targs, env),
                V::Unknown => V::Unknown,
                _ => V::Blocked,
            },
            V::Fn(_, ret) => (**ret).clone(),
            V::Native(recv, name) => self.native(recv, name, u, args, env),
            V::Ext(name) => self.library_call(name, u, args, targs, env, at),
            V::Union(parts) => {
                let all: Vec<V> = parts.iter().map(|p| self.call(p, u, args, targs, env, at)).collect();
                if all.iter().any(|v| matches!(v, V::Blocked | V::Unknown)) { V::Unknown } else { join(all) }
            }
            V::Prim => V::Prim,
            V::Foreign => V::Foreign,
            V::Unknown => V::Unknown,
            V::Inst(_) | V::Struct(..) | V::Both(_) if u.lang == Lang::TypeScript => match self.attr(v, super::ecma::CALLED) {
                V::Func(f) => self.result(&f, u, args, targs, env),
                _ => V::Blocked,
            },
            _ => V::Blocked,
        }
    }

    /// The object a construction gives, with the type arguments the constructor's parameters prove.
    pub(super) fn construct(&self, c: &ClassRef, u: &Rc<Unit>, args: &[Arg], targs: &[TypeId], env: &Env) -> V {
        let class = c.class();
        let steps = self.lineage(c);
        if c.unit.lang == Lang::Python && steps.iter().any(|s| matches!(s, Step::Class(k) if k.class().methods.contains_key("__new__"))) {
            return V::Unknown;
        }
        if class.tparams.is_empty() || !c.args.is_empty() {
            return V::Inst(c.clone());
        }
        let given: Vec<V> = if targs.len() == class.tparams.len() {
            targs.iter().map(|t| self.ty(u, *t, env)).collect()
        } else {
            let constructor = if c.unit.lang == Lang::Python { "__init__" } else { "constructor" };
            let found = class.methods.get(constructor).and_then(|l| l.iter().copied().find(|f| c.unit.func(*f).kind != FuncKind::Signature));
            let bound = found.map(|f| self.infer(&c.unit, f, &class.tparams, u, args, env, None)).unwrap_or_default();
            // `T | undefined` of an argument left out proves nothing
            let mut types: Vec<(String, V)> = Vec::new();
            for p in &class.tparams {
                let v = bound.iter().find(|(n, _)| n == p).map(|(_, v)| v.clone());
                let v = v.or_else(|| self.default_type(&c.unit, class.scope, p, &types)).unwrap_or(V::Blocked);
                types.push((p.clone(), v));
            }
            types.into_iter().map(|(_, v)| v).collect()
        };
        V::Inst(ClassRef { args: Rc::new(given), ..c.clone() })
    }

    /// The parameter an argument fills.
    fn filled<'u>(&self, unit: &'u Unit, f: FuncId, index: usize, keyword: Option<&str>) -> Option<&'u Param> {
        let func = unit.func(f);
        if let Some(k) = keyword {
            return func.params.iter().find(|p| p.name == k);
        }
        let first = usize::from(unit.lang == Lang::Python && func.class.is_some() && !func.is_static);
        let at = index + first;
        match func.params.get(at) {
            Some(p) if p.star == Star::No && !p.keyword_only => Some(p),
            _ => func.params.iter().take(at + 1).find(|p| p.star == Star::Args),
        }
    }

    /// The type variables the arguments of a call prove.
    #[allow(clippy::too_many_arguments)]
    fn infer(&self, unit: &Rc<Unit>, f: FuncId, names: &[String], u: &Rc<Unit>, args: &[Arg], env: &Env, skip: Option<usize>) -> Vec<(String, V)> {
        let mut out = Vec::new();
        for functions in [false, true] {
            for (i, a) in args.iter().enumerate() {
                if a.spread || Some(i) == skip {
                    continue;
                }
                let mut value = a.value;
                while let E::Same(inner) = u.expr(value).kind {
                    value = inner;
                }
                // callbacks last: the types of their parameters may come from the other arguments
                if matches!(u.expr(value).kind, E::Func(_)) != functions {
                    continue;
                }
                let Some(p) = self.filled(unit, f, i, a.keyword.as_deref()) else { continue };
                let Some(t) = p.ty else { continue };
                if !self.mentions(unit, t, names) {
                    continue;
                }
                let v = self.ex(u, a.value, env);
                let v = if p.star == Star::Args && unit.lang != Lang::Python { V::List(boxed(v)) } else { v };
                self.unify(unit, t, &v, names, &mut out, 0);
            }
        }
        out
    }

    fn mentions(&self, unit: &Unit, t: TypeId, names: &[String]) -> bool {
        match &unit.types[t as usize] {
            T::Name { path, args, .. } => path.len() == 1 && names.contains(&path[0]) || args.iter().any(|a| self.mentions(unit, *a, names)),
            T::List(t) | T::Member(t, _) | T::Rec(t) | T::Index(t, _) => self.mentions(unit, *t, names),
            T::Mapped(_, _, t) => self.mentions(unit, *t, names),
            T::Method(f) => unit.func(*f).ret.iter().chain(unit.func(*f).params.iter().filter_map(|p| p.ty.as_ref())).any(|t| self.mentions(unit, *t, names)),
            T::Tuple(ts) | T::Union(ts) | T::All(ts) => ts.iter().any(|t| self.mentions(unit, *t, names)),
            T::Func { params, ret } => self.mentions(unit, *ret, names) || params.iter().any(|t| self.mentions(unit, *t, names)),
            T::Object(m) => m.values().any(|t| self.mentions(unit, *t, names)),
            _ => false,
        }
    }

    pub(super) fn unify(&self, unit: &Rc<Unit>, t: TypeId, v: &V, names: &[String], out: &mut Vec<(String, V)>, depth: usize) {
        if depth > 8 || matches!(v, V::Null) {
            return;
        }
        let returned = |g: &V| match g {
            V::Func(g) => Some(self.result(g, &g.unit.clone(), &[], &[], &None)),
            V::Fn(_, r) => Some((**r).clone()),
            _ => None,
        };
        match &unit.types[t as usize] {
            T::Name { path, args, .. } if args.is_empty() && path.len() == 1 && names.contains(&path[0]) => {
                match out.iter_mut().find(|(n, _)| *n == path[0]) {
                    Some((_, old)) if !same(old, v) => *old = join(vec![old.clone(), v.clone()]),
                    Some(_) => {}
                    None => out.push((path[0].clone(), v.clone())),
                }
            }
            T::Name { path, args, scope, .. } if !args.is_empty() => {
                let head = self.name(unit, *scope, &path[0], None, Want::Type, &None).0;
                match (head, v) {
                    (V::Class(h), V::Inst(c)) if path.len() == 1 => {
                        for step in self.lineage(c) {
                            if let Step::Class(k) = step {
                                if k.is(&h) {
                                    for (a, given) in args.iter().zip(k.args.iter()) {
                                        self.unify(unit, *a, given, names, out, depth + 1);
                                    }
                                }
                            }
                        }
                    }
                    (V::Ext(_), V::Dict(k, x)) if args.len() == 2 => {
                        self.unify(unit, args[0], k, names, out, depth + 1);
                        self.unify(unit, args[1], x, names, out, depth + 1);
                    }
                    (V::Ext(_), V::Tuple(items)) if args.len() == items.len() && path.last().is_some_and(|l| l.eq_ignore_ascii_case("tuple")) => {
                        for (a, given) in args.iter().zip(items) {
                            self.unify(unit, *a, given, names, out, depth + 1);
                        }
                    }
                    (V::Ext(_), V::List(e) | V::Iter(e) | V::Promise(e) | V::Context(e) | V::Rec(e)) => self.unify(unit, args[args.len() - 1], e, names, out, depth + 1),
                    (V::Ext(_), V::Class(c)) if path.last().is_some_and(|l| l.eq_ignore_ascii_case("type")) => self.unify(unit, args[0], &V::Inst(c.clone()), names, out, depth + 1),
                    (V::Ext(_), g) if path.last().is_some_and(|l| l == "Callable") => {
                        if let Some(r) = returned(g) {
                            self.unify(unit, args[args.len() - 1], &r, names, out, depth + 1);
                        }
                    }
                    _ => {}
                }
            }
            T::List(item) => {
                if let V::List(e) | V::Iter(e) = v {
                    self.unify(unit, *item, e, names, out, depth + 1);
                }
            }
            T::Tuple(items) => {
                if let V::Tuple(given) = v {
                    for (t, g) in items.iter().zip(given) {
                        self.unify(unit, *t, g, names, out, depth + 1);
                    }
                }
            }
            T::Union(items) => {
                let open: Vec<TypeId> = items.iter().copied().filter(|t| self.mentions(unit, *t, names)).collect();
                if let [one] = open[..] {
                    self.unify(unit, one, v, names, out, depth + 1);
                }
            }
            T::Func { ret, .. } => {
                if let Some(r) = returned(v) {
                    self.unify(unit, *ret, &r, names, out, depth + 1);
                }
            }
            T::Method(f) => {
                if let (Some(ret), Some(r)) = (unit.func(*f).ret, returned(v)) {
                    self.unify(unit, ret, &r, names, out, depth + 1);
                }
            }
            T::Rec(item) => {
                if let V::Rec(e) = v {
                    self.unify(unit, *item, e, names, out, depth + 1);
                }
            }
            T::Object(members) => {
                if matches!(v, V::Object(..) | V::Struct(..) | V::Inst(_)) {
                    for (name, t) in members.iter().filter(|(_, t)| self.mentions(unit, **t, names)) {
                        self.unify(unit, *t, &self.attr(v, name), names, out, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }

    /// The type variables a function takes from its arguments.
    pub(super) fn variables(&self, unit: &Rc<Unit>, f: FuncId) -> Vec<String> {
        let func = unit.func(f);
        let mut names = func.tparams.clone();
        if unit.lang == Lang::Python {
            let mut stack: Vec<TypeId> = func.params.iter().filter_map(|p| p.ty).collect();
            while let Some(t) = stack.pop() {
                match &unit.types[t as usize] {
                    T::Name { path, args, .. } => {
                        if let [name] = &path[..] {
                            let declared = unit.scopes[0].binds.get(name).is_some_and(|b| b.iter().any(|b| match &b.kind {
                                B::Value { value: Some(e), .. } => match &unit.expr(*e).kind {
                                    E::Call { callee, .. } => matches!(&unit.expr(*callee).kind, E::Name(n) | E::Attr(_, n) if n == "TypeVar"),
                                    _ => false,
                                },
                                _ => false,
                            }));
                            let of_class = func.class.is_some_and(|c| unit.class(c).tparams.contains(name));
                            if declared && !of_class && !names.contains(name) {
                                names.push(name.clone());
                            }
                        }
                        stack.extend(args);
                    }
                    T::List(t) => stack.push(*t),
                    T::Tuple(ts) | T::Union(ts) => stack.extend(ts),
                    _ => {}
                }
            }
        }
        names
    }

    fn extended(&self, f: &FuncRef, u: &Rc<Unit>, args: &[Arg], targs: &[TypeId], env: &Env, skip: Option<usize>) -> Env {
        let names = self.variables(&f.unit, f.id);
        if names.is_empty() {
            return f.env.clone();
        }
        let given: Vec<(String, V)> = if targs.len() == names.len() {
            names.iter().cloned().zip(targs.iter().map(|t| self.ty(u, *t, env))).collect()
        } else {
            let mut found = self.infer(&f.unit, f.id, &names, u, args, env, skip);
            // while a callback is read, what it may prove is not known yet
            for name in names.iter().filter(|_| skip.is_none()) {
                if !found.iter().any(|(n, _)| n == name) {
                    if let Some(v) = self.default_type(&f.unit, f.unit.func(f.id).scope, name, &found) {
                        found.push((name.clone(), v));
                    }
                }
            }
            found
        };
        let (mut types, recv) = match &f.env {
            Some(e) => (e.types.clone(), e.recv.clone()),
            None => (Vec::new(), None),
        };
        types.extend(given);
        Some(Rc::new(EnvData { types, recv }))
    }

    /// The overload the arguments of a call choose: the first that takes them, when those before it certainly do not
    fn overload(&self, f: &FuncRef, u: &Rc<Unit>, args: &[Arg], env: &Env) -> Option<FuncId> {
        if args.iter().any(|a| a.spread) {
            return None;
        }
        let mut maybe = Vec::new();
        for h in f.headers.iter() {
            let first = usize::from(f.unit.lang == Lang::Python && f.unit.func(*h).class.is_some() && !f.unit.func(*h).is_static);
            let params: Vec<&Param> = f.unit.func(*h).params.iter().skip(first).collect();
            let rest = params.iter().any(|p| p.star != Star::No);
            let mut given = vec![false; params.len()];
            let mut fits = Some(true);
            for (i, a) in args.iter().enumerate() {
                let at = match &a.keyword {
                    Some(k) => params.iter().position(|p| p.name == *k && p.star == Star::No),
                    None => (i < params.len() && params[i].star == Star::No && !params[i].keyword_only).then_some(i),
                };
                let Some(at) = at else {
                    fits = if rest { fits.and(None) } else { Some(false) };
                    if fits == Some(false) { break } else { continue }
                };
                given[at] = true;
                match self.takes(f, params[at], u, a.value, env) {
                    Some(true) => {}
                    Some(false) => {
                        fits = Some(false);
                        break;
                    }
                    None => fits = None,
                }
            }
            if params.iter().zip(&given).any(|(p, given)| !given && !p.optional && p.star == Star::No) {
                fits = Some(false);
            }
            match fits {
                Some(true) if maybe.is_empty() => return Some(*h),
                Some(false) => {}
                _ => maybe.push(*h),
            }
        }
        if let [one] = maybe[..] { Some(one) } else { None }
    }

    /// Whether a parameter takes an argument; `None` when it is not told.
    fn takes(&self, f: &FuncRef, p: &Param, u: &Rc<Unit>, value: ExprId, env: &Env) -> Option<bool> {
        let t = p.ty?;
        let mut e = value;
        while let E::Same(inner) = u.expr(e).kind {
            e = inner;
        }
        let constants: Option<Vec<&String>> = match &f.unit.types[t as usize] {
            T::Literal(text) => Some(vec![text]),
            T::Union(all) => all.iter().map(|t| if let T::Literal(text) = &f.unit.types[*t as usize] { Some(text) } else { None }).collect(),
            _ => None,
        };
        if let (Some(constants), E::Text(text)) = (constants, &u.expr(e).kind) {
            return Some(constants.contains(&text));
        }
        let known = |v: &V| matches!(v, V::Prim | V::Inst(_) | V::List(_) | V::Dict(..) | V::Tuple(_) | V::Fn(..) | V::Func(_));
        match (self.ex(u, value, env), self.ty(&f.unit, t, &f.env)) {
            (V::Null, V::Null) => Some(true),
            (v, V::Null) if known(&v) => Some(false),
            (V::Inst(a), V::Inst(b)) if self.is_subclass(&a, &b) => Some(true),
            (V::Inst(a), V::Inst(b)) if a.unit.lang == Lang::Python && !b.class().interface => Some(false),
            (V::Inst(_), V::Prim) | (V::Prim, V::List(_) | V::Dict(..) | V::Fn(..)) | (V::List(_) | V::Dict(..), V::Prim) | (V::Fn(..) | V::Func(_), V::Prim | V::List(_)) => Some(false),
            (V::Prim, V::Inst(b)) if b.unit.lang == Lang::Python => Some(false),
            _ => None,
        }
    }

    /// The value a call of a repository function gives: its written type, else the one type its body returns.
    pub(super) fn result(&self, f: &FuncRef, u: &Rc<Unit>, args: &[Arg], targs: &[TypeId], env: &Env) -> V {
        self.bounded(|| {
            let func = f.unit.func(f.id);
            if func.replaced {
                return V::Unknown;
            }
            let inner = self.extended(f, u, args, targs, env, None);
            let python = f.unit.lang == Lang::Python;
            if !f.headers.is_empty() {
                // the one the arguments choose, else what all of them give
                if let Some(h) = self.overload(f, u, args, env) {
                    let one = FuncRef { id: h, headers: Rc::new(Vec::new()), ..f.clone() };
                    let inner = self.extended(&one, u, args, targs, env, None);
                    if let Some(t) = f.unit.func(h).ret {
                        let v = self.ty(&f.unit, t, &inner);
                        return if f.unit.func(h).is_async && python { V::Promise(boxed(v)) } else { v };
                    }
                }
                let all: Vec<V> = f.headers.iter().map(|h| f.unit.func(*h).ret.map_or(V::Unknown, |t| self.ty(&f.unit, t, &inner))).collect();
                match join(all) {
                    // the function itself has a result too
                    V::Union(_) | V::Blocked | V::Unknown if python && func.class.is_none() => {}
                    V::Union(_) => return V::Blocked,
                    v => return v,
                }
            }
            let wrap = |v: V| {
                if func.is_context {
                    return match v {
                        V::Iter(e) => V::Context(e),
                        _ => V::Blocked,
                    };
                }
                let v = held(v);
                if python && func.is_async && !func.is_generator { V::Promise(boxed(v)) } else { v }
            };
            if let Some(ret) = func.ret {
                return wrap(self.ty(&f.unit, ret, &inner));
            }
            // the type written for the variable or the field that holds the function
            if let (Context::Typed(_) | Context::Member(..), false) = (&func.context, python) {
                let ret = match self.context_type(&f.unit, &func.context, &inner) {
                    V::Fn(_, ret) => *ret,
                    V::Func(g) if g.unit.func(g.id).kind == FuncKind::Signature => self.result(&g, &g.unit.clone(), &[], &[], &None),
                    _ => V::Blocked,
                };
                if !matches!(ret, V::Blocked | V::Unknown | V::Null | V::Prim) {
                    return ret;
                }
            }
            if func.stub || func.kind == FuncKind::Signature {
                return V::Blocked;
            }
            if func.class.is_some() && !func.is_static && self.is_overridden(f) {
                return V::Blocked;
            }
            let given = |list: &[ExprId]| -> V {
                if list.is_empty() {
                    return V::Null;
                }
                join(list.iter().map(|e| self.ex(&f.unit, *e, &inner)).collect())
            };
            if func.is_generator {
                return wrap(V::Iter(boxed(given(&func.yields))));
            }
            let mut v = given(&func.returns);
            // the comment tells what the source does not
            if let (true, Some(doc)) = (untold(&v) && !self.undocumented.get(), func.doc) {
                let doc = self.ty(&f.unit, doc, &inner);
                if documented(&doc) {
                    v = if func.is_async { doc } else { return doc };
                }
            }
            if !python && func.is_async {
                return V::Promise(boxed(self.awaited(&v, f.unit.lang)));
            }
            wrap(v)
        })
    }

    /// The value of a parameter: the receiver, its written type, the type the call gives a callback's parameter.
    pub(super) fn parameter(&self, u: &Rc<Unit>, f: FuncId, i: usize, env: &Env) -> V {
        if i == 0 {
            if let Some(((unit, func), v)) = env.as_ref().and_then(|e| e.recv.as_ref()) {
                if *unit == u.id && *func == f && u.lang == Lang::Python && !u.func(f).is_static {
                    return v.clone();
                }
            }
        }
        let func = u.func(f);
        let Some(p) = func.params.get(i) else { return V::Blocked };
        if let (Lang::Python, 0, Some(c), true, None) = (u.lang, i, func.class, func.name == "__new__", p.ty) {
            return self.this(u, This::Class(c, true), &None);
        }
        if let (Lang::Python, 0, Some(c), false, None) = (u.lang, i, func.class, func.is_static, p.ty) {
            return self.this(u, This::Class(c, func.is_class_method), &None);
        }
        if let Some(t) = p.ty {
            let v = self.ty(u, t, env);
            return match p.star {
                Star::No => v,
                Star::Args if u.lang != Lang::Python => v,
                Star::Args => V::List(boxed(v)),
                Star::Kwargs => V::Dict(boxed(V::Prim), boxed(v)),
            };
        }
        if p.star != Star::No {
            return V::Blocked;
        }
        match &func.context {
            context @ (Context::Typed(_) | Context::Returned(..) | Context::Arg { .. } | Context::Given(_) | Context::Member(..) | Context::Item(_)) => {
                let v = self.passed(&self.context_type(u, context, env), i);
                self.or_documented(u, p, v, env)
            }
            Context::None => match p.default {
                // TypeScript gives the parameter the type of its default
                Some(d) if u.lang == Lang::TypeScript && !matches!(u.expr(d).kind, E::Null | E::List(_) | E::Object(_)) => match self.ex(u, d, env) {
                    // the caller may pass another function or another class
                    V::Func(_) | V::Class(_) => V::Blocked,
                    v => v,
                },
                _ => self.or_documented(u, p, V::Unknown, env),
            },
        }
    }

    /// what the source does not tell of a JavaScript parameter, from its comment.
    fn or_documented(&self, u: &Rc<Unit>, p: &Param, v: V, env: &Env) -> V {
        let Some(doc) = p.doc.filter(|_| untold(&v) && !self.undocumented.get()) else { return v };
        let doc = self.ty(u, doc, env);
        if documented(&doc) { doc } else { v }
    }

    /// The type of the place a value stands at.
    fn context_type(&self, u: &Rc<Unit>, context: &Context, env: &Env) -> V {
        match context {
            Context::None => V::Blocked,
            Context::Typed(t) => self.ty(u, *t, env),
            Context::Returned(t, promise) => {
                let v = self.ty(u, *t, env);
                if *promise { self.awaited(&v, u.lang) } else { v }
            }
            Context::Given(target) => self.ex(u, *target, env),
            Context::Arg { call, index, keyword } => self.argument_type(u, *call, *index, keyword.as_deref(), env),
            Context::Member(outer, name) => match self.context_type(u, outer, env) {
                V::Union(parts) => {
                    let mut all: Vec<V> = parts.iter().map(|p| self.attr(p, name)).filter(|v| !matches!(v, V::Blocked | V::Prim)).collect();
                    if all.len() == 1 { all.remove(0) } else { V::Blocked }
                }
                v => self.attr(&v, name),
            },
            Context::Item(outer) => self.iterate_in(&self.context_type(u, outer, env), u.lang),
        }
    }

    /// The type a function type gives its parameter `i`; every function type of a union must give the same.
    fn passed(&self, v: &V, i: usize) -> V {
        let parts = match v {
            V::Union(parts) => &parts[..],
            one => std::slice::from_ref(one),
        };
        let mut given: Option<V> = None;
        for p in parts {
            let callable = match p {
                V::Inst(_) | V::Struct(..) | V::Both(_) => self.attr(p, super::ecma::CALLED),
                p => p.clone(),
            };
            let one = match callable {
                V::Fn(params, _) => params.get(i).cloned().unwrap_or(V::Blocked),
                V::Func(f) => match f.unit.func(f.id).params.get(i) {
                    Some(Param { ty: Some(t), star: Star::No, .. }) => self.ty(&f.unit, *t, &f.env),
                    _ => V::Blocked,
                },
                _ => continue,
            };
            match &given {
                Some(other) if !same(other, &one) => return V::Blocked,
                _ => given = Some(one),
            }
        }
        given.unwrap_or(V::Blocked)
    }

    /// The type a call gives its argument: the parameter's, or a function type with what a library function passes.
    fn argument_type(&self, u: &Rc<Unit>, call: ExprId, index: usize, keyword: Option<&str>, env: &Env) -> V {
        let (E::Call { callee, args, targs } | E::New { callee, args, targs }) = &u.expr(call).kind else { return V::Blocked };
        let passes = |params: Vec<V>| V::Fn(Rc::new(params), boxed(V::Blocked));
        match self.called(self.ex(u, *callee, env)) {
            // `jobs.push((x) => …)`: an element of the list
            V::Native(recv, name) if matches!((&*recv, &*name, index), (V::List(_), "push" | "unshift" | "add" | "fill" | "append", 0) | (V::Dict(..), "set", 1)) => match *recv {
                V::List(e) | V::Dict(_, e) => *e,
                _ => V::Blocked,
            },
            V::Native(recv, name) => passes(self.native_callback(&recv, &name, index, keyword, u.lang)),
            V::Ext(name) => {
                let positional = |k: usize| args.iter().filter(|a| a.keyword.is_none() && !a.spread).nth(k).map(|a| self.iterate_in(&self.ex(u, a.value, env), u.lang));
                match (known(&name), keyword, index) {
                    (Some("sorted" | "min" | "max"), Some("key"), _) => passes(positional(0).into_iter().collect()),
                    (Some("filter"), None, 0) => passes(positional(1).into_iter().collect()),
                    (Some("map"), None, 0) => passes((1..args.len()).map_while(positional).collect()),
                    (Some("Array.from"), None, 1) => passes(positional(0).into_iter().collect()),
                    _ => V::Blocked,
                }
            }
            V::Func(f) if f.headers.is_empty() => {
                let Some(t) = self.filled(&f.unit, f.id, index, keyword).and_then(|p| p.ty) else { return V::Blocked };
                let inner = self.extended(&f, u, args, targs, env, Some(index));
                self.ty(&f.unit, t, &inner)
            }
            // the overload is not chosen: all must give the same
            V::Func(f) => V::Union(f.headers.iter().filter_map(|h| {
                let t = self.filled(&f.unit, *h, index, keyword)?.ty?;
                let one = FuncRef { id: *h, headers: Rc::new(Vec::new()), ..f.clone() };
                Some(self.ty(&f.unit, t, &self.extended(&one, u, args, targs, env, Some(index))))
            }).collect()),
            V::Class(c) => {
                let constructor = if c.unit.lang == Lang::Python { "__init__" } else { "constructor" };
                let Some([f]) = c.class().methods.get(constructor).map(|l| &l[..]) else { return V::Blocked };
                let Some(t) = self.filled(&c.unit, *f, index, keyword).and_then(|p| p.ty) else { return V::Blocked };
                self.ty(&c.unit, t, &c.env(None))
            }
            V::Fn(params, _) => params.get(index).cloned().unwrap_or(V::Blocked),
            v @ (V::Inst(_) | V::Struct(..) | V::Both(_)) if u.lang == Lang::TypeScript => self.passed(&v, index),
            _ => V::Blocked,
        }
    }

    /// What a method of a library collection passes to its callback.
    fn native_callback(&self, recv: &V, name: &str, index: usize, keyword: Option<&str>, lang: Lang) -> Vec<V> {
        if lang == Lang::Python {
            return match (recv, name, keyword) {
                (V::List(e), "sort", Some("key")) => vec![(**e).clone()],
                _ => Vec::new(),
            };
        }
        if index != 0 {
            return Vec::new();
        }
        match recv {
            V::List(e) => array_callback(name, e, recv),
            V::Tuple(items) => {
                let e = join(items.clone());
                array_callback(name, &e, &V::List(boxed(e.clone())))
            }
            V::Dict(k, v) if name == "forEach" => vec![(**v).clone(), (**k).clone()],
            V::Promise(e) if name == "then" => vec![(**e).clone()],
            _ => Vec::new(),
        }
    }

    /// The value a function passed as an argument gives.
    fn called_back(&self, u: &Rc<Unit>, arg: Option<&Arg>, env: &Env) -> V {
        let Some(arg) = arg.filter(|a| !a.spread) else { return V::Blocked };
        match self.ex(u, arg.value, env) {
            V::Func(f) => self.result(&f, u, &[], &[], env),
            V::Fn(_, r) => *r,
            V::Class(c) if c.unit.lang == Lang::Python => V::Inst(c),
            _ => V::Blocked,
        }
    }

    /// The result of a method of a library value.
    fn native(&self, recv: &V, name: &str, u: &Rc<Unit>, args: &[Arg], env: &Env) -> V {
        let list = |v: V| V::List(boxed(v));
        let iter = |v: V| V::Iter(boxed(v));
        let pair = |a: &V, b: &V| V::Tuple(vec![a.clone(), b.clone()]);
        let first = || args.first().map(|a| self.ex(u, a.value, env)).unwrap_or(V::Blocked);
        let back = || self.called_back(u, args.first(), env);
        if u.lang == Lang::Python {
            return match recv {
                V::List(e) => match name {
                    "pop" | "popleft" => (**e).clone(),
                    "copy" | "union" | "difference" | "intersection" | "symmetric_difference" => match args {
                        [] => recv.clone(),
                        _ => match first() {
                            V::List(o) if same(e, &o) => recv.clone(),
                            _ => V::Blocked,
                        },
                    },
                    "append" | "extend" | "insert" | "remove" | "sort" | "reverse" | "clear" | "add" | "discard" | "update" | "appendleft" => V::Null,
                    "index" | "count" | "issubset" | "issuperset" | "isdisjoint" => V::Prim,
                    _ => V::Blocked,
                },
                V::Dict(k, v) => match name {
                    "get" | "pop" | "setdefault" => match args.get(1) {
                        Some(d) => join(vec![(**v).clone(), self.ex(u, d.value, env)]),
                        None => (**v).clone(),
                    },
                    "items" => list(pair(k, v)),
                    "values" => list((**v).clone()),
                    "keys" => list((**k).clone()),
                    "copy" => recv.clone(),
                    "popitem" => pair(k, v),
                    "clear" | "update" => V::Null,
                    _ => V::Blocked,
                },
                V::Iter(e) if name == "__next__" || name == "__anext__" => (**e).clone(),
                _ => V::Blocked,
            };
        }
        match recv {
            V::Tuple(items) => self.native(&list(join(items.clone())), name, u, args, env),
            V::List(e) => match name {
                "map" => list(back()),
                "flatMap" => match back() {
                    V::List(inner) => V::List(inner),
                    v @ (V::Inst(_) | V::Prim) => list(v),
                    _ => V::Blocked,
                },
                "filter" | "slice" | "reverse" | "sort" | "toSorted" | "toReversed" | "splice" | "fill" | "copyWithin" => recv.clone(),
                "concat" => {
                    let same_items = args.iter().all(|a| !a.spread && match self.ex(u, a.value, env) {
                        V::List(o) => same(e, &o),
                        o => same(e, &o),
                    });
                    if same_items { recv.clone() } else { V::Blocked }
                }
                "flat" if args.is_empty() => match &**e {
                    V::List(_) => (**e).clone(),
                    V::Inst(_) | V::Prim => recv.clone(),
                    _ => V::Blocked,
                },
                "find" | "findLast" | "at" | "pop" | "shift" => (**e).clone(),
                "entries" => iter(pair(&V::Prim, e)),
                "values" => iter((**e).clone()),
                "reduce" | "reduceRight" if args.len() == 1 => (**e).clone(),
                "push" | "unshift" | "indexOf" | "lastIndexOf" | "findIndex" | "findLastIndex" | "includes" | "some" | "every" | "join" | "has" | "delete" => V::Prim,
                "add" => recv.clone(),
                "forEach" | "clear" => V::Null,
                _ => V::Blocked,
            },
            V::Dict(k, v) => match name {
                "get" => (**v).clone(),
                "values" => iter((**v).clone()),
                "keys" => iter((**k).clone()),
                "entries" => iter(pair(k, v)),
                "set" => recv.clone(),
                "has" | "delete" => V::Prim,
                "forEach" | "clear" => V::Null,
                _ => V::Blocked,
            },
            V::Promise(e) => match name {
                "then" if args.len() == 1 => V::Promise(boxed(self.awaited(&back(), u.lang))),
                "then" => V::Blocked,
                "catch" => V::Promise(boxed(join(vec![(**e).clone(), self.awaited(&back(), u.lang)]))),
                "finally" => recv.clone(),
                _ => V::Blocked,
            },
            _ => V::Blocked,
        }
    }

    /// `new Map<K, T>()`, `new Set(xs)`, `new Array<T>()`
    pub(super) fn library_new(&self, name: &str, u: &Rc<Unit>, args: &[Arg], targs: &[TypeId], env: &Env, _at: ExprId) -> V {
        let types: Vec<V> = targs.iter().map(|t| self.ty(u, *t, env)).collect();
        if !types.is_empty() {
            return self.library_type(name, &types, false);
        }
        let given = args.first().map(|a| self.iterate_in(&self.ex(u, a.value, env), u.lang));
        match (name, given) {
            ("Map" | "WeakMap", None) => V::Dict(boxed(V::Null), boxed(V::Null)),
            ("Map", Some(V::Tuple(kv))) if kv.len() == 2 => V::Dict(boxed(kv[0].clone()), boxed(kv[1].clone())),
            // `new Map([[k, v]])`: the entries are written as lists
            ("Map", Some(_)) => match args.first().map(|a| &u.expr(a.value).kind) {
                Some(E::List(entries)) => {
                    let mut keys = Vec::new();
                    let mut values = Vec::new();
                    for e in entries {
                        let E::List(kv) = &u.expr(*e).kind else { return V::Blocked };
                        let [k, v] = kv[..] else { return V::Blocked };
                        keys.push(self.ex(u, k, env));
                        values.push(self.ex(u, v, env));
                    }
                    V::Dict(boxed(assigned(keys)), boxed(assigned(values)))
                }
                _ => V::Blocked,
            },
            ("Set" | "Array" | "WeakSet", None) => V::List(boxed(V::Null)),
            ("Set", Some(e)) => V::List(boxed(e)),
            ("Array", Some(_)) => V::Blocked,
            ("Promise", _) => V::Promise(boxed(V::Blocked)),
            _ => self.library_type(name, &[], false),
        }
    }

    fn library_call(&self, name: &str, u: &Rc<Unit>, args: &[Arg], targs: &[TypeId], env: &Env, at: Option<ExprId>) -> V {
        let plain: Vec<&Arg> = args.iter().filter(|a| a.keyword.is_none()).collect();
        if plain.iter().any(|a| a.spread) {
            return V::Blocked;
        }
        let value = |i: usize| plain.get(i).map(|a| self.ex(u, a.value, env)).unwrap_or(V::Blocked);
        let item = |i: usize| self.iterate_in(&value(i), u.lang);
        let list = |v: V| V::List(boxed(v));
        let iter = |v: V| V::Iter(boxed(v));
        let Some(short) = known(name).or((name == "Symbol.for").then_some("Symbol")) else { return V::Foreign };
        if u.lang != Lang::Python {
            return match short {
                "Array.from" if plain.len() == 1 => list(item(0)),
                "Array.from" => list(self.called_back(u, plain.get(1).copied(), env)),
                "Array.of" => list(join((0..plain.len()).map(value).collect())),
                "Object.values" => match value(0) {
                    V::Rec(v) => V::List(v),
                    _ => V::Blocked,
                },
                "Object.entries" => match value(0) {
                    V::Rec(v) => list(V::Tuple(vec![V::Prim, *v])),
                    _ => V::Blocked,
                },
                "Object.keys" => list(V::Prim),
                "Object.freeze" | "Object.seal" => value(0),
                // an object without any member
                "Object.create" if matches!(value(0), V::Null) => V::Rec(boxed(V::Unknown)),
                "Promise.resolve" => V::Promise(boxed(self.awaited(&value(0), u.lang))),
                "Promise.all" => match plain.first().map(|a| &u.expr(a.value).kind) {
                    Some(E::List(items)) if items.iter().all(|i| !matches!(u.expr(*i).kind, E::Spread(_))) => {
                        V::Promise(boxed(V::Tuple(items.iter().map(|i| self.awaited(&self.ex(u, *i, env), u.lang)).collect())))
                    }
                    _ => match value(0) {
                        V::List(e) | V::Iter(e) => V::Promise(boxed(list(self.awaited(&e, u.lang)))),
                        V::Tuple(items) => V::Promise(boxed(V::Tuple(items.iter().map(|i| self.awaited(i, u.lang)).collect()))),
                        _ => V::Blocked,
                    },
                },
                "Promise.race" | "Promise.any" => V::Promise(boxed(self.awaited(&item(0), u.lang))),
                "String" | "Number" | "Boolean" => V::Prim,
                "Symbol" => V::Ext(SYMBOL.into()),
                _ => V::Foreign,
            };
        }
        match short {
            "cast" => match targs {
                [t] => self.ty(u, *t, env),
                _ => V::Blocked,
            },
            "sorted" => list(item(0)),
            "list" | "set" | "frozenset" | "deque" if plain.is_empty() => list(V::Null),
            "list" | "set" | "frozenset" | "deque" => list(item(0)),
            "tuple" if plain.len() == 1 => match value(0) {
                t @ V::Tuple(_) => t,
                v => list(self.iterate_in(&v, u.lang)),
            },
            "dict" if args.is_empty() => V::Dict(boxed(V::Null), boxed(V::Null)),
            "dict" => match (value(0), args.len()) {
                (d @ V::Dict(..), 1) => d,
                _ => V::Blocked,
            },
            "reversed" | "iter" | "aiter" => iter(item(0)),
            "next" | "anext" => match (value(0), plain.get(1)) {
                (V::Iter(e), None) => if short == "anext" { V::Promise(e) } else { *e },
                (V::Iter(e), Some(d)) if short == "next" => join(vec![*e, self.ex(u, d.value, env)]),
                (V::Unknown, _) => V::Unknown,
                _ => V::Blocked,
            },
            "min" | "max" if plain.len() == 1 && !args.iter().any(|a| a.keyword.as_deref() == Some("default")) => item(0),
            "min" | "max" if plain.len() > 1 => join((0..plain.len()).map(value).collect()),
            "enumerate" => iter(V::Tuple(vec![V::Prim, item(0)])),
            "zip" => iter(V::Tuple((0..plain.len()).map(item).collect())),
            "filter" => iter(item(1)),
            "map" => iter(self.called_back(u, plain.first().copied(), env)),
            "copy" | "deepcopy" | "replace" if name.starts_with("copy.") || name.starts_with("dataclasses.") => value(0),
            "type" if plain.len() == 1 => match value(0) {
                V::Inst(c) => V::Class(c),
                _ => V::Blocked,
            },
            "super" if args.is_empty() => self.python_super(u, env, at),
            "len" | "str" | "int" | "float" | "bool" | "bytes" | "repr" | "isinstance" | "issubclass" | "hasattr" | "callable" | "abs" | "round" | "ord" | "chr" | "hash" | "id" | "format" | "input" | "sum" | "any" | "all" | "hex" | "oct" | "bin" | "ascii" => {
                // `sum` of repository objects is their `__add__`
                if short == "sum" && !matches!(item(0), V::Prim) { V::Blocked } else { V::Prim }
            }
            "range" => list(V::Prim),
            "print" | "setattr" | "delattr" => V::Null,
            "getattr" | "eval" | "vars" | "globals" | "locals" | "gather" | "NewType" | "partial" | "namedtuple" | "defaultdict" | "OrderedDict" => V::Blocked,
            _ => V::Foreign,
        }
    }

    /// `super()` in a method: the receiver seen from the bases of the class the method is written in.
    fn python_super(&self, u: &Rc<Unit>, env: &Env, at: Option<ExprId>) -> V {
        let mut scope = at.map(|e| u.expr(e).scope);
        while let Some(s) = scope {
            if let ScopeKind::Func(f) = u.scopes[s as usize].kind {
                let func = u.func(f);
                let new = func.name == "__new__";
                let Some(class) = func.class.filter(|_| !func.is_static || new) else { return V::Unknown };
                let own = ClassRef { unit: u.clone(), id: class, args: Rc::new(Vec::new()) };
                let recv = env.as_ref().and_then(|e| e.recv.as_ref()).filter(|((unit, g), _)| *unit == u.id && *g == f).map(|(_, v)| v.clone());
                let recv = recv.unwrap_or_else(|| self.this(u, This::Class(class, func.is_class_method || new), &None));
                return V::Super(own, func.is_class_method || new, boxed(recv));
            }
            scope = u.scopes[s as usize].parent;
        }
        V::Unknown
    }

    // ---- library values ----

    pub(super) fn iterate_in(&self, v: &V, lang: Lang) -> V {
        match v {
            V::List(e) | V::Iter(e) => (**e).clone(),
            V::Tuple(items) => join(items.clone()),
            V::Dict(k, _) if lang == Lang::Python => (**k).clone(),
            V::Dict(k, v) => V::Tuple(vec![(**k).clone(), (**v).clone()]),
            V::Prim => V::Prim,
            V::Foreign => V::Foreign,
            V::Unknown => V::Unknown,
            V::Inst(_) if lang == Lang::Python => {
                for (method, again) in [("__iter__", true), ("__aiter__", true), ("__getitem__", false)] {
                    match self.attr(v, method) {
                        V::Func(f) => {
                            let r = self.result(&f, &f.unit.clone(), &[], &[], &None);
                            if !again {
                                return r;
                            }
                            return match r {
                                V::Iter(e) | V::List(e) => *e,
                                V::Inst(_) => {
                                    let next = if method == "__iter__" { "__next__" } else { "__anext__" };
                                    match self.attr(&r, next) {
                                        V::Func(n) => match self.result(&n, &n.unit.clone(), &[], &[], &None) {
                                            V::Promise(e) if method == "__aiter__" => *e,
                                            e if method == "__iter__" => e,
                                            _ => V::Blocked,
                                        },
                                        _ => V::Blocked,
                                    }
                                }
                                _ => V::Blocked,
                            };
                        }
                        V::Unknown => return V::Unknown,
                        _ => {}
                    }
                }
                V::Blocked
            }
            V::Union(parts) => join(parts.iter().map(|p| self.iterate_in(p, lang)).collect()),
            V::Both(parts) => parts.iter().map(|p| self.iterate_in(p, lang)).find(|v| !matches!(v, V::Blocked)).unwrap_or(V::Blocked),
            _ => V::Blocked,
        }
    }

    pub(super) fn index(&self, v: &V, literal: Option<&Sel>, lang: Lang) -> V {
        match v {
            V::List(e) => (**e).clone(),
            V::Tuple(items) => match literal {
                Some(Sel::At(i)) => items.get(*i).cloned().unwrap_or(V::Blocked),
                _ => join(items.clone()),
            },
            V::Rec(e) => (**e).clone(),
            V::Both(parts) => parts.iter().map(|p| self.index(p, literal, lang)).find(|v| !matches!(v, V::Blocked)).unwrap_or(V::Blocked),
            V::Struct(s, t, env) if literal.is_none() && matches!(s.types[*t as usize], T::Mapped(..)) => match &s.types[*t as usize] {
                T::Mapped(_, _, ty) => self.ty(s, *ty, env),
                _ => V::Blocked,
            },
            // a Python mapping; a JavaScript `Map` has no index
            V::Dict(_, e) if lang == Lang::Python => (**e).clone(),
            V::Prim => V::Prim,
            V::Foreign => V::Foreign,
            V::Unknown => V::Unknown,
            V::Inst(c) if c.unit.lang == Lang::Python => match self.attr(v, "__getitem__") {
                V::Func(f) => self.result(&f, &f.unit.clone(), &[], &[], &None),
                V::Unknown => V::Unknown,
                _ => V::Blocked,
            },
            V::Inst(_) | V::Struct(..) | V::Object(..) => match literal {
                Some(Sel::Key(k)) => self.attr(v, k),
                _ => V::Blocked,
            },
            V::Class(c) if c.unit.lang == Lang::Python => V::Class(c.clone()),
            V::Ext(_) => V::Unknown,
            _ => V::Blocked,
        }
    }

    pub(super) fn awaited(&self, v: &V, lang: Lang) -> V {
        match v {
            V::Promise(e) => if lang == Lang::Python { (**e).clone() } else { self.awaited(e, lang) },
            V::Unknown => V::Unknown,
            V::Foreign => V::Foreign,
            V::Prim | V::Null => v.clone(),
            V::Union(parts) => join(parts.iter().map(|p| self.awaited(p, lang)).collect()),
            _ if lang == Lang::Python => V::Blocked,
            // a value that is not a promise is given back, unless its class has a `then`
            V::Inst(c) => {
                let thenable = self.lineage(c).iter().any(|s| match s {
                    Step::Class(k) => k.class().methods.contains_key("then"),
                    Step::Gap(..) => true,
                });
                if thenable { V::Blocked } else { v.clone() }
            }
            V::List(_) | V::Dict(..) | V::Tuple(_) | V::Rec(_) | V::Object(..) | V::Struct(..) | V::Both(_) | V::Module(..) => v.clone(),
            _ => V::Blocked,
        }
    }

    pub(super) fn entered(&self, v: &V, is_async: bool) -> V {
        match v {
            V::Context(e) => (**e).clone(),
            V::Foreign | V::Prim => V::Foreign,
            V::Unknown => V::Unknown,
            V::Inst(_) => match self.attr(v, if is_async { "__aenter__" } else { "__enter__" }) {
                V::Func(f) => match (self.result(&f, &f.unit.clone(), &[], &[], &None), is_async) {
                    (V::Promise(e), true) => *e,
                    (e, false) => e,
                    _ => V::Blocked,
                },
                V::Unknown => V::Unknown,
                _ => V::Blocked,
            },
            _ => V::Blocked,
        }
    }

    /// The value is written as a collection that the file fills afterwards.
    pub(super) fn starts_collection(&self, u: &Unit, e: ExprId) -> bool {
        match &u.expr(e).kind {
            E::List(_) | E::Dict(_) => true,
            E::Call { callee, args, .. } => args.is_empty() && matches!(&u.expr(*callee).kind, E::Name(n) if matches!(n.as_str(), "list" | "set" | "dict" | "deque")),
            E::New { callee, targs, .. } => targs.is_empty() && matches!(&u.expr(*callee).kind, E::Name(n) if matches!(n.as_str(), "Map" | "Set" | "Array" | "WeakMap" | "WeakSet")),
            _ => false,
        }
    }

    /// The collection with what the calls on its name put in it.
    pub(super) fn grown(&self, u: &Rc<Unit>, scope: ScopeId, name: &str, v: V, env: &Env) -> V {
        let puts: Vec<Growth> = u.grown.get(name).into_iter().flatten().filter(|g| self.owner_of(u, g.scope, name) == Some(scope)).map(|g| g.how).collect();
        self.with_growth(u, v, &puts, env)
    }

    pub(super) fn with_growth(&self, u: &Rc<Unit>, v: V, puts: &[Growth], env: &Env) -> V {
        if puts.is_empty() {
            return v;
        }
        match v {
            V::List(e) => {
                let mut all = vec![*e];
                for p in puts {
                    all.push(match p {
                        Growth::Item(x) | Growth::Pair(_, x) => self.ex(u, *x, env),
                        Growth::All(x) => self.iterate_in(&self.ex(u, *x, env), u.lang),
                        Growth::Unknown => V::Blocked,
                    });
                }
                V::List(boxed(assigned(all)))
            }
            V::Dict(k, e) => {
                let (mut keys, mut all) = (vec![*k], vec![*e]);
                for p in puts {
                    match p {
                        Growth::Pair(a, b) => {
                            keys.push(self.ex(u, *a, env));
                            all.push(self.ex(u, *b, env));
                        }
                        _ => all.push(V::Blocked),
                    }
                }
                V::Dict(boxed(assigned(keys)), boxed(assigned(all)))
            }
            v => v,
        }
    }
}

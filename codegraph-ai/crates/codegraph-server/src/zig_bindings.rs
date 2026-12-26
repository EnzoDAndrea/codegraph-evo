// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Zig call sites resolved as
//! the compiler's static lookup resolves them. Zig has no shadowing: a name that is a
//! parameter or a local of the function around the call is not a container declaration;
//! otherwise the name is the declaration of the container around the call or of an enclosing
//! one (the file is the root container). A path `A.B.f` follows `@import` of a repository
//! file (relative to the importing file), containers and `const` aliases of such paths;
//! `x.m()` with `x` a parameter declared `T`, `*T` or `*const T` of a repository container is
//! a statically dispatched method call. Generic (`comptime`) values, other values, modules of
//! the build and the standard library stay open.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

#[derive(Deserialize)]
struct Container {
    name: Option<String>,
    parent: Option<usize>,
    #[serde(default)]
    lines: (usize, usize),
}

#[derive(Deserialize)]
struct Func {
    name: String,
    kind: String,
    container: Option<usize>,
    params: Vec<(String, String)>,
    locals: Vec<String>,
    /// declared return type as written.
    #[serde(default)]
    ret: Option<String>,
    /// every local declaration with the initializer of a single `const/var x = …;`.
    #[serde(default)]
    bindings: Vec<(String, String)>,
    /// of a function that returns a type
    #[serde(default)]
    lines: Option<(usize, usize)>,
}

/// a type as written, in the scope that writes it, with the types its `comptime` parameters stand for.
#[derive(Clone, PartialEq, Debug)]
struct Ty {
    file: usize,
    container: Option<usize>,
    text: String,
    bound: Vec<(String, Ty)>,
}

impl Ty {
    fn with(&self, text: &str) -> Ty {
        Ty { text: text.trim().to_owned(), ..self.clone() }
    }

    /// Without the error set (`E!T`), then without the optional (`?T`).
    fn unwrapped(&self) -> Ty {
        let at = top_level(&self.text, |s, i| s.as_bytes()[i] == b'!').map_or(0, |i| i + 1);
        self.with(self.text[at..].trim().trim_start_matches('?'))
    }

    /// The elements of a slice, an array or a pointer to one.
    fn element(&self) -> Option<Ty> {
        let t = self.text.trim().trim_start_matches(['*', '?']).trim();
        let t = t.strip_prefix("const ").unwrap_or(t).trim();
        let close = t.strip_prefix('[').and_then(|r| r.find(']'))? + 2;
        let t = t[close..].trim();
        Some(self.with(t.strip_prefix("const ").unwrap_or(t)))
    }
}

/// The first position outside brackets and strings where `is` holds.
fn top_level(text: &str, is: impl Fn(&str, usize) -> bool) -> Option<usize> {
    let mut depth = 0i32;
    let mut quoted = false;
    for (i, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            _ if quoted => {}
            '(' | '[' | '{' => {
                if depth == 0 && is(text, i) {
                    return Some(i);
                }
                depth += 1;
            }
            ')' | ']' | '}' => depth -= 1,
            _ if depth == 0 && is(text, i) => return Some(i),
            _ => {}
        }
    }
    None
}

/// The position after the bracket that closes the one `text` starts with.
fn after_bracket(text: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut quoted = false;
    for (i, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            _ if quoted => {}
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn word_at(word: &'static str) -> impl Fn(&str, usize) -> bool {
    move |s, i| s[i..].starts_with(word) && i > 0 && !s.as_bytes()[i - 1].is_ascii_alphanumeric() && s.as_bytes().get(i + word.len()).is_none_or(|c| !c.is_ascii_alphanumeric() && *c != b'_')
}

/// the type a value of the declared return type `ret` has once unwrapped by `try`/`orelse`/`catch`/
/// `.?`: after the error union `!`, without `?`, `*` and `const`.
fn unwrapped_type(ret: &str) -> &str {
    let mut depth = 0i32;
    let mut after_bang = 0;
    for (i, c) in ret.char_indices() {
        match c {
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => depth -= 1,
            '!' if depth == 0 => after_bang = i + 1,
            _ => {}
        }
    }
    let mut ty = ret[after_bang..].trim();
    loop {
        let next = ty.strip_prefix('?').or_else(|| ty.strip_prefix('*')).or_else(|| ty.strip_prefix("const ")).map(str::trim_start);
        match next {
            Some(rest) => ty = rest,
            None => return ty,
        }
    }
}

/// `(callee, unwraps)` of an initializer `[try] f(…) [orelse … | catch … | .?]`.
fn call_initializer(init: &str) -> Option<&str> {
    let s = init.trim();
    let s = s.strip_prefix("try").filter(|r| r.starts_with(char::is_whitespace)).map(str::trim_start).unwrap_or(s);
    let open = s.find('(')?;
    let mut depth = 0i32;
    let mut close = None;
    for (i, c) in s[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + i);
                    break;
                }
            }
            _ => {}
        }
    }
    let rest = s[close? + 1..].trim();
    let unwraps = rest.is_empty() || rest == ".?" || rest.starts_with("orelse ") || rest.starts_with("catch ") || rest.starts_with("catch|");
    unwraps.then(|| s[..open].trim())
}

#[derive(Deserialize)]
struct Decl {
    name: String,
    container: Option<usize>,
    value: String,
}

#[derive(Deserialize)]
struct Model {
    containers: Vec<Container>,
    funcs: Vec<Func>,
    decls: Vec<Decl>,
    /// (container, name, declared type) of the named container fields.
    #[serde(default)]
    fields: Vec<(Option<usize>, String, String)>,
}

/// one segment of a value chain `a.b(…).c.?.d`.
#[derive(Debug, PartialEq)]
enum Seg {
    Name(String),
    /// `(…)` after a name: a call of it
    Call,
    /// `.?` / `.*`: unwrapping keeps the container type
    Unwrap,
}

/// the segments of `[try] a.b(…).c.?` without trailing `orelse …` / `catch …`; None for anything
/// else (indexing, literals, builtins, operators).
fn chain_segments(text: &str) -> Option<Vec<Seg>> {
    let s = text.trim();
    let s = s.strip_prefix("try").filter(|r| r.starts_with(char::is_whitespace)).map(str::trim_start).unwrap_or(s);
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let ident = |i: &mut usize| -> Option<String> {
        let start = *i;
        while *i < b.len() && (b[*i].is_ascii_alphanumeric() || b[*i] == b'_') {
            *i += 1;
        }
        (*i > start && !b[start].is_ascii_digit()).then(|| s[start..*i].to_owned())
    };
    out.push(Seg::Name(ident(&mut i)?));
    while i < b.len() {
        match b[i] {
            b'(' => {
                let mut depth = 0i32;
                while i < b.len() {
                    match b[i] {
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
                if i >= b.len() || !matches!(out.last(), Some(Seg::Name(_))) {
                    return None;
                }
                i += 1;
                out.push(Seg::Call);
            }
            b'.' if i + 1 < b.len() && (b[i + 1] == b'?' || b[i + 1] == b'*') => {
                i += 2;
                out.push(Seg::Unwrap);
            }
            b'.' => {
                i += 1;
                out.push(Seg::Name(ident(&mut i)?));
            }
            c if c.is_ascii_whitespace() => {
                let rest = s[i..].trim_start();
                if rest.is_empty() || rest.starts_with("orelse ") || rest.starts_with("catch ") || rest.starts_with("catch|") {
                    break;
                }
                return None;
            }
            _ => return None,
        }
    }
    Some(out)
}

/// A scope or value the lookup reaches.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Target {
    /// A container of a file (None: the file's root struct).
    Container(usize, Option<usize>),
    Func(usize, usize),
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out
}

/// Path segments of a callee (`a.b.c`, `@import("x.zig").f`); None for other expressions
/// (and for `.init()`, a decl literal: a declaration of the result type).
fn segments(callee: &str) -> Option<Vec<String>> {
    let callee = callee.trim();
    if callee.starts_with('.') {
        return None;
    }
    let (head, rest) = if let Some(after) = callee.strip_prefix("@import(") {
        let end = after.find(')')?;
        let arg = after[..end].trim();
        let s = arg.strip_prefix('"')?.strip_suffix('"')?;
        (Some(format!("@import:{s}")), after[end + 1..].trim_start().to_owned())
    } else {
        (None, callee.to_owned())
    };
    let mut out: Vec<String> = head.into_iter().collect();
    let rest = rest.strip_prefix('.').unwrap_or(&rest).to_owned();
    if rest.is_empty() {
        return if out.is_empty() { None } else { Some(out) };
    }
    for seg in rest.split('.') {
        let seg = seg.trim();
        let ok = !seg.is_empty() && (seg.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        if !ok {
            return None;
        }
        out.push(seg.to_owned());
    }
    Some(out)
}

struct Resolver<'a> {
    files: Vec<(String, Model)>,
    by_path: HashMap<String, usize>,
    func_ids: &'a HashMap<(String, usize), NodeId>,
}

impl Resolver<'_> {
    /// The declaration `name` in a container (fn, child container or alias), with the scope it
    /// is in for aliases.
    fn member(&self, file: usize, container: Option<usize>, name: &str, guard: &mut HashSet<(usize, Option<usize>, String)>) -> Result<Option<Target>, &'static str> {
        let m = &self.files[file].1;
        let fns: Vec<usize> = m.funcs.iter().enumerate().filter(|(_, f)| f.kind == "fn" && f.container == container && f.name == name).map(|(i, _)| i).collect();
        let children: Vec<usize> = m.containers.iter().enumerate().filter(|(_, c)| c.parent == container && c.name.as_deref() == Some(name)).map(|(i, _)| i).collect();
        let aliases: Vec<&Decl> = m.decls.iter().filter(|d| d.container == container && d.name == name).collect();
        match (fns.as_slice(), children.as_slice(), aliases.as_slice()) {
            ([f], [], []) => Ok(Some(Target::Func(file, *f))),
            ([], [c], []) => Ok(Some(Target::Container(file, Some(*c)))),
            ([], [], [d]) => {
                if d.value.trim() == "@This()" {
                    return Ok(Some(Target::Container(file, container)));
                }
                if !guard.insert((file, container, name.to_owned())) {
                    return Err("cycle");
                }
                let segs = segments(&d.value).ok_or("value")?;
                self.path(file, container, &segs, None, guard).map(Some)
            }
            ([], [], []) => Ok(None),
            _ => Err("ambiguous"),
        }
    }

    /// Lexical lookup of a name from a container outward to the file's root struct.
    fn lexical(&self, file: usize, mut container: Option<usize>, name: &str, guard: &mut HashSet<(usize, Option<usize>, String)>) -> Result<Target, &'static str> {
        loop {
            if let Some(t) = self.member(file, container, name, guard)? {
                return Ok(t);
            }
            match container {
                Some(c) => container = self.files[file].1.containers[c].parent,
                None => return Err("external"),
            }
        }
    }

    /// The target of a path in a scope; `func` is the function around the use (its
    /// parameters and locals are values, not declarations).
    fn path(&self, file: usize, container: Option<usize>, segs: &[String], func: Option<usize>, guard: &mut HashSet<(usize, Option<usize>, String)>) -> Result<Target, &'static str> {
        let first = &segs[0];
        let mut target = if let Some(import) = first.strip_prefix("@import:") {
            self.import(file, import)?
        } else {
            if let Some(f) = func {
                let fm = &self.files[file].1.funcs[f];
                if let Some((_, ty)) = fm.params.iter().find(|(n, _)| n == first) {
                    // `x.m()` on a parameter of a container type
                    if segs.len() != 2 {
                        return Err("value");
                    }
                    let ty = ty.trim();
                    let ty = ty.strip_prefix("*const").or_else(|| ty.strip_prefix('*')).unwrap_or(ty).trim();
                    let tsegs = if ty == "@This()" {
                        return self.method(file, self.files[file].1.funcs[f].container, &segs[1]);
                    } else {
                        segments(ty).ok_or("value")?
                    };
                    let t = self.path(file, container, &tsegs, None, guard)?;
                    return match t {
                        Target::Container(tf, tc) => self.method(tf, tc, &segs[1]),
                        Target::Func(..) => Err("value"),
                    };
                }
                if fm.locals.iter().any(|l| l == first) {
                    // `x.m()` with every declaration of `x` initialized by a call of a uniquely
                    // resolved function whose declared return type is a repository container
                    if segs.len() == 2 {
                        if let Some(Target::Container(tf, tc)) = self.local_type(file, container, f, first) {
                            return self.method(tf, tc, &segs[1]);
                        }
                    }
                    return Err("value");
                }
            }
            self.lexical(file, container, first, guard)?
        };
        for seg in &segs[1..] {
            target = match target {
                // not a declaration: a field or an enum value of the container
                Target::Container(tf, tc) => self.member(tf, tc, seg, guard)?.ok_or("member")?,
                Target::Func(..) => return Err("value"),
            };
        }
        Ok(target)
    }

    /// the container type of the local `name` of the function `func`: every declaration of the name
    /// is a single `const/var name = f(…)` (unwrapped by `try`/`orelse`/`catch`/`.?`) with `f` resolved to one
    /// function whose declared return type names a repository container; any other declaration (a capture, a
    /// tuple, a value) or two different types give nothing.
    fn local_type(&self, file: usize, container: Option<usize>, func: usize, name: &str) -> Option<Target> {
        let declarations: Vec<&(String, String)> = self.files[file].1.funcs[func].bindings.iter().filter(|(n, _)| n == name).collect();
        let mut found = None;
        if declarations.is_empty() {
            return None;
        }
        for (_, init) in declarations {
            let callee = call_initializer(init)?;
            let segs = segments(callee)?;
            // one step only: an initializer called on another local is not followed
            let fm = &self.files[file].1.funcs[func];
            if fm.locals.contains(&segs[0]) && !fm.params.iter().any(|(p, _)| p == &segs[0]) {
                return None;
            }
            let Ok(Target::Func(tf, ti)) = self.path(file, container, &segs, Some(func), &mut HashSet::new()) else { return None };
            let callee_fn = &self.files[tf].1.funcs[ti];
            let ty = unwrapped_type(callee_fn.ret.as_deref()?);
            let target = if ty == "@This()" {
                Target::Container(tf, callee_fn.container)
            } else {
                let tsegs = segments(ty)?;
                match self.path(tf, callee_fn.container, &tsegs, None, &mut HashSet::new()) {
                    Ok(t @ Target::Container(..)) => t,
                    _ => return None,
                }
            };
            if found.is_some_and(|f| f != target) {
                return None;
            }
            found = Some(target);
        }
        found
    }

    /// the repository container a declared type (`*T`, `?*T`, `E!T`, `@This()`) written in the
    /// scope `(file, container)` names.
    fn declared_container(&self, file: usize, container: Option<usize>, ty: &str) -> Option<(usize, Option<usize>)> {
        let ty = unwrapped_type(ty);
        if ty == "@This()" {
            return Some((file, container));
        }
        match self.path(file, container, &segments(ty)?, None, &mut HashSet::new()) {
            Ok(Target::Container(tf, tc)) => Some((tf, tc)),
            _ => None,
        }
    }

    /// the container a function returns.
    fn returns(&self, file: usize, func: usize) -> Option<(usize, Option<usize>)> {
        let f = &self.files[file].1.funcs[func];
        self.declared_container(file, f.container, f.ret.as_deref()?)
    }

    /// the container type of the value `segs` in the function `func` (a parameter, a local whose
    /// declarations all deduce one type, a declaration path), each step unique; `budget` bounds the deduction steps.
    fn chain_type(&self, file: usize, container: Option<usize>, func: usize, segs: &[Seg], budget: &mut usize, seen: &mut HashSet<String>) -> Option<(usize, Option<usize>)> {
        enum State {
            Scope(Target),
            Value(usize, Option<usize>),
        }
        let Some(Seg::Name(head)) = segs.first() else { return None };
        let fm = &self.files[file].1.funcs[func];
        let mut state = if let Some((_, ty)) = fm.params.iter().find(|(n, _)| n == head) {
            let (tf, tc) = self.declared_container(file, container, ty)?;
            State::Value(tf, tc)
        } else if fm.locals.iter().any(|l| l == head) {
            let (tf, tc) = self.local_container(file, container, func, head, budget, seen)?;
            State::Value(tf, tc)
        } else {
            State::Scope(self.lexical(file, container, head, &mut HashSet::new()).ok()?)
        };
        let mut i = 1;
        while i < segs.len() {
            match &segs[i] {
                Seg::Unwrap => {
                    if !matches!(state, State::Value(..)) {
                        return None;
                    }
                }
                Seg::Call => {
                    // a call of the head itself: `f(…)` with `f` a function
                    let State::Scope(Target::Func(tf, ti)) = state else { return None };
                    *budget = budget.checked_sub(1)?;
                    let (rf, rc) = self.returns(tf, ti)?;
                    state = State::Value(rf, rc);
                }
                Seg::Name(n) => {
                    let call = segs.get(i + 1) == Some(&Seg::Call);
                    state = match (state, call) {
                        (State::Scope(Target::Container(tf, tc)), false) => State::Scope(self.member(tf, tc, n, &mut HashSet::new()).ok()??),
                        (State::Scope(Target::Container(tf, tc)), true) => match self.member(tf, tc, n, &mut HashSet::new()).ok()?? {
                            Target::Func(ff, fi) => {
                                *budget = budget.checked_sub(1)?;
                                let (rf, rc) = self.returns(ff, fi)?;
                                State::Value(rf, rc)
                            }
                            Target::Container(..) => return None,
                        },
                        (State::Value(tf, tc), true) => {
                            let Ok(Target::Func(ff, fi)) = self.method(tf, tc, n) else { return None };
                            *budget = budget.checked_sub(1)?;
                            let (rf, rc) = self.returns(ff, fi)?;
                            State::Value(rf, rc)
                        }
                        (State::Value(tf, tc), false) => {
                            let found: Vec<&(Option<usize>, String, String)> = self.files[tf].1.fields.iter().filter(|(c, name, _)| *c == tc && name == n).collect();
                            let [(_, _, ty)] = found[..] else { return None };
                            *budget = budget.checked_sub(1)?;
                            let (rf, rc) = self.declared_container(tf, tc, ty)?;
                            State::Value(rf, rc)
                        }
                        (State::Scope(Target::Func(..)), _) => return None,
                    };
                    if call {
                        i += 1;
                    }
                }
            }
            i += 1;
        }
        match state {
            State::Value(tf, tc) => Some((tf, tc)),
            State::Scope(_) => None,
        }
    }

    /// the container type of a local whose declarations are all initialized by a chain of one
    /// deduced type (also through other locals, cycles stopped).
    fn local_container(&self, file: usize, container: Option<usize>, func: usize, name: &str, budget: &mut usize, seen: &mut HashSet<String>) -> Option<(usize, Option<usize>)> {
        if !seen.insert(name.to_owned()) {
            return None;
        }
        *budget = budget.checked_sub(1)?;
        let declarations: Vec<&(String, String)> = self.files[file].1.funcs[func].bindings.iter().filter(|(n, _)| n == name).collect();
        let mut found = None;
        for (_, init) in &declarations {
            // the type the declaration writes, or the type of a literal `T{ … }`
            let written = init.strip_prefix(": ").or_else(|| init.trim_end().strip_suffix('}').and_then(|b| b.split_once('{')).map(|(ty, _)| ty.trim()));
            let t = match written {
                Some(ty) => self.declared_container(file, container, ty)?,
                None => self.chain_type(file, container, func, &chain_segments(init)?, budget, seen)?,
            };
            if found.is_some_and(|f| f != t) {
                return None;
            }
            found = Some(t);
        }
        seen.remove(name);
        found
    }

    /// `x.….m()` whose receiver chain deduces a repository container: its unique method `m`.
    fn chain_method(&self, file: usize, container: Option<usize>, func: usize, callee: &str) -> Option<Target> {
        let mut segs = chain_segments(callee)?;
        let Some(Seg::Name(method)) = segs.pop() else { return None };
        if segs.is_empty() {
            return None;
        }
        let (tf, tc) = self.chain_type(file, container, func, &segs, &mut 8, &mut HashSet::new())?;
        self.method(tf, tc, &method).ok()
    }

    /// `e.m()`: the method of the container that is the type of the value `e`.
    fn value_method(&self, file: usize, container: Option<usize>, func: Option<usize>, callee: &str) -> Option<Target> {
        let callee = callee.trim();
        let mut dot = None;
        let mut from = 0;
        while let Some(i) = top_level(&callee[from..], |s, i| s.as_bytes()[i] == b'.') {
            dot = Some(from + i);
            from += i + 1;
        }
        let (receiver, name) = (callee[..dot?].trim(), callee[dot? + 1..].trim());
        let value = self.value(file, container, func, receiver, 0)?;
        let ((tf, tc), _) = self.container_of(&value, 0)?;
        self.method(tf, tc, name).ok()
    }

    /// The container a type names, and what its parameters stand for.
    #[allow(clippy::type_complexity)]
    fn container_of(&self, ty: &Ty, depth: usize) -> Option<((usize, Option<usize>), Vec<(String, Ty)>)> {
        if depth > 12 {
            return None;
        }
        let text = unwrapped_type(&ty.text);
        if let Some((_, to)) = ty.bound.iter().find(|(n, _)| n == text) {
            return self.container_of(to, depth + 1);
        }
        if text == "@This()" {
            return Some(((ty.file, ty.container), ty.bound.clone()));
        }
        // `Box(Node)`: the container the function returns
        if let (Some(open), true) = (text.find('('), text.ends_with(')') && !text.starts_with('@')) {
            let Ok(Target::Func(tf, ti)) = self.path(ty.file, ty.container, &segments(&text[..open])?, None, &mut HashSet::new()) else { return None };
            let model = &self.files[tf].1;
            let f = &model.funcs[ti];
            let lines = f.lines?;
            let mut found = model.containers.iter().enumerate().filter(|(_, c)| c.name.is_none() && c.parent == f.container && lines.0 <= c.lines.0 && c.lines.1 <= lines.1);
            let (index, _) = found.next().filter(|_| found.next().is_none())?;
            let mut arguments = Vec::new();
            let mut rest = &text[open + 1..text.len() - 1];
            while !rest.trim().is_empty() {
                let end = top_level(rest, |s, i| s.as_bytes()[i] == b',').unwrap_or(rest.len());
                arguments.push(ty.with(&rest[..end]));
                rest = rest.get(end + 1..).unwrap_or("");
            }
            let bound = f.params.iter().map(|(n, _)| n.trim_start_matches("comptime ").trim().to_owned()).zip(arguments).collect();
            return Some(((tf, Some(index)), bound));
        }
        let segs = segments(text)?;
        match self.path(ty.file, ty.container, &segs, None, &mut HashSet::new()) {
            Ok(Target::Container(tf, tc)) => Some(((tf, tc), if tf == ty.file && tc == ty.container { ty.bound.clone() } else { Vec::new() })),
            // `const Nodes = List(Node);`
            Err("value") => {
                let (f, c, value) = self.declaration(ty.file, ty.container, &segs)?;
                self.container_of(&Ty { file: f, container: c, text: value, bound: Vec::new() }, depth + 1)
            }
            _ => None,
        }
    }

    /// The text of the only `const`/`var` a path names, and its scope.
    fn declaration(&self, file: usize, container: Option<usize>, segs: &[String]) -> Option<(usize, Option<usize>, String)> {
        let (name, scope) = segs.split_last()?;
        let mut at = if scope.is_empty() { (file, container) } else {
            match self.path(file, container, scope, None, &mut HashSet::new()) {
                Ok(Target::Container(f, c)) => (f, c),
                _ => return None,
            }
        };
        loop {
            let mut found = self.files[at.0].1.decls.iter().filter(|d| d.container == at.1 && d.name == *name);
            if let Some(d) = found.next() {
                return found.next().is_none().then(|| (at.0, at.1, d.value.clone()));
            }
            at.1 = match at.1 {
                Some(c) if scope.is_empty() => self.files[at.0].1.containers[c].parent,
                _ => return None,
            };
        }
    }

    /// The type of an expression, where the source writes it: a parameter, a local, a field, a declaration, the result of
    /// a function, an element, what `try`, `orelse`, `catch`, `.?` or a capture take out of it, a literal `T{…}`.
    fn value(&self, file: usize, container: Option<usize>, func: Option<usize>, text: &str, depth: usize) -> Option<Ty> {
        if depth > 12 {
            return None;
        }
        let s = text.trim();
        let again = |t: &str| self.value(file, container, func, t, depth + 1);
        let here = |t: &str| Ty { file, container, text: t.trim().to_owned(), bound: Vec::new() };
        if let Some(t) = s.strip_prefix(": ") {
            return Some(here(t));
        }
        if let Some(e) = s.strip_prefix("|?") {
            return again(e).map(|t| t.unwrapped());
        }
        if let Some(e) = s.strip_prefix("|[") {
            return again(e)?.element();
        }
        if let Some(e) = s.strip_prefix("try ") {
            let t = again(e)?;
            let at = top_level(&t.text, |s, i| s.as_bytes()[i] == b'!').map_or(0, |i| i + 1);
            return Some(t.with(&t.text[at..]));
        }
        if let Some(rest) = s.strip_prefix("if").map(str::trim_start).filter(|r| r.starts_with('(')) {
            let rest = &rest[after_bracket(rest)?..];
            let at = top_level(rest, word_at("else"))?;
            let (a, b) = (again(&rest[..at])?, again(&rest[at + 4..])?);
            return (self.container_of(&a, 0)? == self.container_of(&b, 0)?).then_some(a);
        }
        for word in ["orelse", "catch"] {
            if let Some(at) = top_level(s, word_at(word)) {
                return again(&s[..at]).map(|t| t.unwrapped());
            }
        }
        if let Some(e) = s.strip_prefix('&') {
            return again(e);
        }
        if s.starts_with('(') && after_bracket(s) == Some(s.len()) {
            return again(&s[1..s.len() - 1]);
        }
        if s.ends_with('}') {
            let open = top_level(s, |s, i| s.as_bytes()[i] == b'{').filter(|o| *o > 0 && !s.starts_with('.'))?;
            return Some(here(&s[..open]));
        }
        // a chain: its first operand, then the suffixes
        enum State {
            Scope(Target),
            Value(Ty),
        }
        let word = |s: &str| s.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(s.len());
        let returned = |f: usize, i: usize, bound: Vec<(String, Ty)>| {
            let callee = &self.files[f].1.funcs[i];
            Some(Ty { file: f, container: callee.container, text: callee.ret.clone()?, bound })
        };
        let named = |f: usize, c: Option<usize>, n: &str, scope: Result<Option<Target>, &'static str>| match scope {
            Ok(Some(t)) => Some(State::Scope(t)),
            Err("value") => {
                let (df, dc, value) = self.declaration(f, c, &[n.to_owned()])?;
                self.value(df, dc, None, &value, depth + 1).map(State::Value)
            }
            _ => None,
        };
        let (mut state, mut rest) = if s.starts_with('(') {
            let end = after_bracket(s)?;
            (State::Value(again(&s[..end])?), &s[end..])
        } else if s.starts_with("@import(") {
            let end = after_bracket(&s[7..])? + 7;
            let Some([import]) = segments(&s[..end]).as_deref().map(|x| [x[0].clone()]) else { return None };
            (State::Scope(self.import(file, import.strip_prefix("@import:")?).ok()?), &s[end..])
        } else {
            let end = word(s);
            let head = &s[..end];
            if head.is_empty() || head.as_bytes()[0].is_ascii_digit() {
                return None;
            }
            let f = func.map(|f| &self.files[file].1.funcs[f]);
            let state = if let Some((_, ty)) = f.and_then(|f| f.params.iter().find(|(n, _)| n == head)) {
                State::Value(here(ty))
            } else if f.is_some_and(|f| f.locals.iter().any(|l| l == head)) {
                let mut types = f?.bindings.iter().filter(|(n, _)| n == head).map(|(_, init)| if init.is_empty() { None } else { again(init) });
                let first = types.next()??;
                let same = self.container_of(&first, 0);
                if !types.all(|t| t.is_some_and(|t| t == first || same.is_some() && self.container_of(&t, 0) == same)) {
                    return None;
                }
                State::Value(first)
            } else {
                named(file, container, head, self.lexical(file, container, head, &mut HashSet::new()).map(Some))?
            };
            (state, &s[end..])
        };
        loop {
            rest = rest.trim_start();
            if rest.is_empty() {
                break;
            }
            if rest.starts_with('(') {
                let State::Scope(Target::Func(f, i)) = state else { return None };
                state = State::Value(returned(f, i, Vec::new())?);
                rest = &rest[after_bracket(rest)?..];
            } else if rest.starts_with('[') {
                let State::Value(t) = state else { return None };
                let end = after_bracket(rest)?;
                state = State::Value(if rest[..end].contains("..") { t } else { t.element()? });
                rest = &rest[end..];
            } else if rest.starts_with(".?") || rest.starts_with(".*") {
                let State::Value(t) = state else { return None };
                let mark = if rest.starts_with(".?") { '?' } else { '*' };
                let inner = t.text.trim().strip_prefix(mark)?.trim_start();
                state = State::Value(t.with(inner.strip_prefix("const ").unwrap_or(inner)));
                rest = &rest[2..];
            } else if let Some(r) = rest.strip_prefix('.') {
                let end = word(r);
                let (name, after) = (&r[..end], &r[end..]);
                state = match state {
                    State::Scope(Target::Container(f, c)) => named(f, c, name, self.member(f, c, name, &mut HashSet::new()))?,
                    State::Scope(Target::Func(..)) => return None,
                    State::Value(t) => {
                        let ((f, c), bound) = self.container_of(&t, 0)?;
                        match self.files[f].1.fields.iter().find(|(fc, n, _)| *fc == c && n == name) {
                            Some((_, _, ty)) => State::Value(Ty { file: f, container: c, text: ty.clone(), bound }),
                            None => {
                                let Ok(Target::Func(mf, mi)) = self.method(f, c, name) else { return None };
                                let open = after.trim_start();
                                if !open.starts_with('(') {
                                    return None;
                                }
                                rest = &open[after_bracket(open)?..];
                                state = State::Value(returned(mf, mi, bound)?);
                                continue;
                            }
                        }
                    }
                };
                rest = after;
            } else {
                return None;
            }
        }
        match state {
            State::Value(t) => Some(t),
            State::Scope(_) => None,
        }
    }

    fn method(&self, file: usize, container: Option<usize>, name: &str) -> Result<Target, &'static str> {
        let m = &self.files[file].1;
        let fns: Vec<usize> = m.funcs.iter().enumerate().filter(|(_, f)| f.kind == "fn" && f.container == container && f.name == name).map(|(i, _)| i).collect();
        match fns.as_slice() {
            [f] => Ok(Target::Func(file, *f)),
            [] => Err("field"),
            _ => Err("ambiguous"),
        }
    }

    /// `@import("x.zig")` relative to the importing file; other names are modules of the build
    /// or the standard library.
    fn import(&self, file: usize, name: &str) -> Result<Target, &'static str> {
        if !name.ends_with(".zig") {
            return Err("module");
        }
        let dir = Path::new(&self.files[file].0).parent().unwrap_or(Path::new(""));
        let target = normalize(&dir.join(name)).to_string_lossy().into_owned();
        match self.by_path.get(&target) {
            Some(&f) => Ok(Target::Container(f, None)),
            None => Err("unresolved_import"),
        }
    }
}

pub fn resolve(graph: &mut CodeGraph) {
    let mut models: Vec<(String, Model)> = Vec::new();
    let mut func_ids: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut callers: Vec<NodeId> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        if node.properties.get_string("language") != Some("zig") {
            continue;
        }
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        match node.node_type {
            NodeType::CodeFile => {
                if let Some(m) = node.properties.get_string("zig_model").and_then(|s| serde_json::from_str::<Model>(s).ok()) {
                    models.push((path.clone(), m));
                }
            }
            NodeType::Function => {
                if let Some(i) = node.properties.get_int("zig_func") {
                    func_ids.insert((path.clone(), i as usize), id);
                }
            }
            _ => {}
        }
        if node.properties.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if callers.is_empty() || models.is_empty() {
        return;
    }
    models.sort_by(|a, b| a.0.cmp(&b.0));
    let by_path: HashMap<String, usize> = models.iter().enumerate().map(|(i, (p, _))| (p.clone(), i)).collect();
    let resolver = Resolver { files: models, by_path, func_ids: &func_ids };

    callers.sort();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        let Some(&file) = resolver.by_path.get(&path) else { continue };
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("zig_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let callee = site["callee"].as_str().unwrap_or("").to_owned();
            let container = site["container"].as_u64().map(|c| c as usize);
            let func = site["func"].as_u64().map(|f| f as usize);
            let mut outcome = match segments(&callee) {
                None if callee.trim_start().starts_with('.') => Err("decl_literal"),
                None => Err("expression"),
                Some(segs) => resolver.path(file, container, &segs, func, &mut HashSet::new()),
            };
            // a value chain the one-step rules leave open
            if matches!(outcome, Err("value" | "expression")) {
                let found = func.and_then(|f| resolver.chain_method(file, container, f, &callee));
                if let Some(t @ Target::Func(..)) = found.or_else(|| resolver.value_method(file, container, func, &callee)) {
                    outcome = Ok(t);
                }
            }
            let target = match outcome {
                Ok(Target::Func(tf, ti)) => match resolver.func_ids.get(&(resolver.files[tf].0.clone(), ti)) {
                    Some(&id) => id,
                    None => {
                        site["reason"] = "external".into();
                        remaining.push(site);
                        continue;
                    }
                },
                Ok(Target::Container(..)) => {
                    site["reason"] = "type".into();
                    remaining.push(site);
                    continue;
                }
                Err(reason) => {
                    site["reason"] = reason.into();
                    remaining.push(site);
                    continue;
                }
            };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", "zig_scope_v1")
                .with("resolved_by", "zig_scope")
                .with("is_direct", "true")
                .with("call_site_callee", callee)
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            let _ = graph.add_edge(caller, target, EdgeType::Calls, props);
        }
        if !changed {
            continue;
        }
        let names: Vec<String> = remaining.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).fold(Vec::new(), |mut acc, n| {
            if !acc.contains(&n) {
                acc.push(n);
            }
            acc
        });
        let mut props = node.properties.clone();
        if remaining.is_empty() {
            props = props.with("unresolved_call_sites", "[]".to_owned()).with("unresolved_calls", Vec::<String>::new());
        } else {
            props = props.with("unresolved_calls", names).with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        }
        let _ = graph.update_node_properties(caller, props);
    }
}

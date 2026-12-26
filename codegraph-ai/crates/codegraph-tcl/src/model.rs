// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the namespaces, procedures,
//! command sites, sourced files and required packages of one Tcl file, from the native
//! parser (`parse.rs`). A procedure's qualified name is the one `proc` creates when it runs:
//! relative to the namespace current at that point (`namespace eval` bodies; inside a
//! procedure body, that procedure's namespace).

use crate::parse::{Command, Script, Via};
use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use serde::Serialize;

/// Tcl 8.6 core commands and the procedures of its script library: never a procedure of
/// the repository unless redefined.
pub const BUILTINS: &[&str] = &[
    "after", "append", "apply", "array", "auto_execok", "auto_import", "auto_load", "auto_mkindex", "auto_qualify", "auto_reset", "binary",
    "break", "case", "catch", "cd", "chan", "clock", "close", "concat", "continue", "coroutine", "dict", "encoding", "eof", "error", "eval",
    "exec", "exit", "expr", "fblocked", "fconfigure", "fcopy", "file", "fileevent", "flush", "for", "foreach", "format", "gets", "glob",
    "global", "history", "if", "incr", "info", "interp", "join", "lappend", "lassign", "lindex", "linsert", "list", "llength", "lmap", "load",
    "lrange", "lrepeat", "lreplace", "lreverse", "lsearch", "lset", "lsort", "namespace", "open", "package", "parray", "pid", "pkg_mkIndex",
    "proc", "puts", "pwd", "read", "regexp", "regsub", "rename", "return", "scan", "seek", "set", "socket", "source", "split", "string",
    "subst", "switch", "tailcall", "tcl_endOfWord", "tcl_findLibrary", "tcl_startOfNextWord", "tcl_startOfPreviousWord", "tcl_wordBreakAfter",
    "tcl_wordBreakBefore", "tell", "throw", "time", "trace", "try", "unknown", "unload", "unset", "update", "uplevel", "upvar", "variable",
    "vwait", "while", "yield", "yieldto", "zlib",
];

#[derive(Debug, Clone, Serialize)]
pub struct Namespace {
    /// Fully qualified (`::a::b`).
    pub name: String,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Proc {
    /// Fully qualified (`::a::f`).
    pub name: String,
    /// The namespace in which the body runs.
    pub namespace: String,
    /// The `namespace eval` block (index) around the definition.
    pub block: Option<usize>,
    /// a method (`constructor` included) of this TclOO class: no command of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// The procedure whose body defines it.
    pub defined_in: Option<usize>,
    /// Defined inside a script argument (if, catch, foreach, …) or another procedure:
    /// only when that code runs.
    pub conditional: bool,
    pub params: Vec<String>,
    pub defaults: usize,
    pub variadic: bool,
    /// the parameters (index) the body runs in the caller's frame (`uplevel 1 $p`,
    /// `uplevel $p`).
    pub uplevel: Vec<usize>,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    #[serde(skip)]
    pub complexity: Option<ComplexityMetrics>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Site {
    /// The command name as written.
    pub name: String,
    /// The namespace current when it runs.
    pub namespace: String,
    pub args: usize,
    /// Reached through `[...]`.
    pub substitution: bool,
    pub caller: Option<usize>,
    pub line: usize,
    pub col: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    /// a site of the braced argument `deferred.1` of the command site `deferred.0`.
    pub deferred: Option<(usize, usize)>,
    /// a command named like a Tcl builtin; the server keeps it only if the repository
    /// redefines or renames that name (`rename catch builtin_catch; proc catch …`), else drops it.
    pub builtin: bool,
    /// the method called: `my m`, `next`, `$x m`, `Class new`
    pub method: Option<Method>,
    /// the command is named (`set f ::a::p`, `after 10 [list ::a::p 1]`), not run
    pub value: bool,
}

/// a method call of TclOO.
#[derive(Debug, Clone, Serialize)]
pub struct Method {
    /// my | next | object | new; `held`: the first word is a variable, nothing after it is a literal
    pub how: &'static str,
    pub name: String,
    /// `object`: the class whose `new` or `create` gave the variable its only value, and the namespace it is named in
    pub class: Option<(String, String)>,
    #[serde(skip)]
    pub variable: Option<String>,
}

/// `oo::class create NAME {…}`, `oo::define NAME {…}`.
#[derive(Debug, Clone, Serialize)]
pub struct Class {
    pub name: String,
    /// as written, looked up from `namespace`
    pub superclasses: Vec<String>,
    pub namespace: String,
    /// a `mixin`, `filter`, `forward` or `unknown` changes what a method call runs
    pub dynamic: bool,
}

/// a `namespace import` pattern, qualified in the namespace that imports.
#[derive(Debug, Clone, Serialize)]
pub struct Import {
    pub name: String,
    pub force: bool,
    /// the pattern imported, qualified
    pub source: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Model {
    /// the imports of the file (the resolver applies a global-namespace one to this
    /// file only).
    pub imports: Vec<Import>,
    /// the `namespace export` patterns, qualified; the classes
    pub exports: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub classes: Vec<Class>,
    /// the methods `oo::objdefine` gives to an object the file does not name with its class (`*`: any)
    pub objects: Vec<String>,
    pub namespaces: Vec<Namespace>,
    pub procs: Vec<Proc>,
    /// Literal paths of `source` commands.
    pub sources: Vec<String>,
    /// `package require` names.
    pub requires: Vec<String>,
    pub provides: Vec<String>,
    /// Names whose meaning the file changes at run time: `rename` (both names), `interp
    /// alias` targets, `namespace import -force` patterns.
    pub dynamic: Vec<String>,
    /// names that answer in a namespace only when it has no procedure of that name (no fallback on the global
    /// one): `namespace import` patterns without `-force`, namespaces with a `namespace path` (`ns::*`).
    #[serde(default)]
    pub shadowing: Vec<String>,
    #[serde(skip)]
    pub sites: Vec<Site>,
    /// (command name, argument texts) of every command with a literal name, for the SDC and
    /// EDA extractors.
    #[serde(skip)]
    pub commands: Vec<(String, Vec<String>)>,
}

/// `a` in `::x` → `::x::a`; `::a` stays; `b::c` in `::x` → `::x::b::c`.
pub fn qualify(namespace: &str, name: &str) -> String {
    if name.starts_with("::") {
        return normalize(name);
    }
    if namespace == "::" { normalize(&format!("::{name}")) } else { normalize(&format!("{namespace}::{name}")) }
}

/// Collapse runs of colons (`a:::b` is `a::b` in Tcl) and drop a trailing separator.
fn normalize(name: &str) -> String {
    let mut out = String::new();
    let mut colons = 0;
    for ch in name.chars() {
        if ch == ':' {
            colons += 1;
            continue;
        }
        if colons >= 2 {
            out.push_str("::");
        } else if colons == 1 {
            out.push(':');
        }
        colons = 0;
        out.push(ch);
    }
    if colons >= 2 && out.is_empty() {
        out.push_str("::");
    }
    out
}

struct Builder<'s> {
    source: &'s [u8],
    line_starts: Vec<usize>,
    model: Model,
    namespace: String,
    block: Option<usize>,
    caller: Option<usize>,
    /// inside a script argument of a builtin or a procedure body
    conditional: bool,
    /// the command site and argument of the deferred script being walked
    deferred: Option<(usize, usize)>,
    /// per procedure, how often a word of a command is a name, and the classes whose object `set`
    /// puts in a variable
    words: std::collections::HashMap<(Option<usize>, String), usize>,
    objects: std::collections::HashMap<(Option<usize>, String), (String, String)>,
    /// the command a variable holds (`set f ::a::p`)
    held: std::collections::HashMap<(Option<usize>, String), String>,
    /// the `list` commands that `eval` and `uplevel` run (by start)
    run_lists: std::collections::HashSet<usize>,
}

pub fn analyze(script: &Script, source: &[u8]) -> Model {
    let mut line_starts = vec![0];
    for (i, b) in source.iter().enumerate() {
        if *b == b'\n' {
            line_starts.push(i + 1);
        }
    }
    let mut b = Builder { source, line_starts, model: Model::default(), namespace: "::".to_owned(), block: None, caller: None, conditional: false, deferred: None, words: Default::default(), objects: Default::default(), held: Default::default(), run_lists: Default::default() };
    b.script(script);
    b.receivers();
    b.model
}

impl<'s> Builder<'s> {
    fn position(&self, byte: usize) -> (usize, usize) {
        let line = match self.line_starts.binary_search(&byte) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        (line + 1, byte - self.line_starts[line])
    }

    fn text(&self, start: usize, end: usize) -> String {
        String::from_utf8_lossy(&self.source[start..end]).into_owned()
    }

    fn script(&mut self, script: &Script) {
        for c in &script.commands {
            self.command(c);
        }
    }

    /// The nested scripts of a word, as code of the current context.
    fn nested(&mut self, command: &Command) {
        for w in &command.words {
            for s in &w.nested {
                let saved = self.conditional;
                if s.via == Via::Script {
                    self.conditional = true;
                }
                self.script(s);
                self.conditional = saved;
            }
        }
    }

    /// `$x m` with `set x [Class new …]` the only command that names `x` in the procedure.
    fn receivers(&mut self) {
        for i in 0..self.model.sites.len() {
            let caller = self.model.sites[i].caller;
            let Some(variable) = self.model.sites[i].method.as_ref().and_then(|m| m.variable.clone()) else { continue };
            let key = (caller, variable);
            let param = caller.is_some_and(|c| self.model.procs[c].params.contains(&key.1));
            if !param && self.words.get(&key) == Some(&1) {
                self.model.sites[i].method.as_mut().unwrap().class = self.objects.get(&key).cloned();
                // `set f ::a::p; $f 1` in a procedure runs `::a::p`
                if let (Some(_), Some(command)) = (caller, self.held.get(&key)) {
                    let site = &mut self.model.sites[i];
                    site.name = command.clone();
                    site.args += usize::from(site.method.as_ref().is_some_and(|m| m.how == "object"));
                    site.end_byte = site.start_byte + key.1.len() + 1;
                    site.method = None;
                }
            }
        }
        // a variable that holds no object of a known class: not known to be a method call
        let kept: Vec<bool> = self.model.sites.iter().map(|s| s.method.as_ref().is_none_or(|m| !matches!(m.how, "object" | "held") || m.class.is_some())).collect();
        if kept.contains(&false) {
            let mut index = Vec::with_capacity(kept.len());
            let mut next = 0;
            for k in &kept {
                index.push(next);
                next += usize::from(*k);
            }
            let mut k = kept.iter();
            self.model.sites.retain(|_| *k.next().unwrap());
            for s in &mut self.model.sites {
                if let Some((outer, _)) = &mut s.deferred {
                    *outer = index[*outer];
                }
            }
        }
    }

    /// The names a command writes or may write: its literal words, split as lists (`foreach {a b} …`).
    fn note_words(&mut self, c: &Command) {
        for w in c.words.iter().skip(1) {
            if let Some(text) = w.literal.as_ref().filter(|t| t.len() < 200) {
                for name in list_words(text) {
                    *self.words.entry((self.caller, name)).or_default() += 1;
                }
            }
        }
        if let ([_, variable, value], Some("set")) = (&c.words[..], c.name()) {
            if let (Some(variable), Some(command)) = (&variable.literal, value.literal.as_ref().filter(|v| !v.is_empty() && !v.contains(char::is_whitespace))) {
                self.held.insert((self.caller, variable.clone()), command.clone());
            }
            if let (Some(variable), [script]) = (&variable.literal, &value.nested[..]) {
                if let [made] = &script.commands[..] {
                    if let (Some(class), Some("new" | "create")) = (made.name(), made.words.get(1).and_then(|w| w.literal.as_deref())) {
                        if value.end - value.start == made.end - made.start + 2 {
                            self.objects.insert((self.caller, variable.clone()), (class.to_owned(), self.namespace.clone()));
                        }
                    }
                }
            }
        }
    }

    fn method_of(&self, c: &Command, name: &str) -> Option<Method> {
        let word = c.words.get(1).and_then(|w| w.literal.clone());
        let method = |how, name| Some(Method { how, name, class: None, variable: None });
        match (name, word) {
            ("my", Some(m)) => method("my", m),
            ("next", _) => method("next", self.caller.map(|c| self.model.procs[c].name.rsplit("::").next().unwrap_or("").to_owned())?),
            (_, Some(m)) if m == "new" || m == "create" => method("new", "constructor".to_owned()),
            _ => None,
        }
        .filter(|m| m.how == "new" || self.caller.is_some_and(|c| self.model.procs[c].class.is_some()))
    }

    /// the absolute names (`::a::p`) given as values, which a procedure of that name makes references;
    /// `eval [list ::a::p …]` and `uplevel 1 [list …]` run the command at once.
    fn command_names(&mut self, c: &Command, name: &str) {
        let values: &[crate::parse::Word] = match name {
            "proc" | "namespace" | "variable" | "global" | "upvar" | "rename" | "interp" | "package" | "source" | "unset" | "info" | "array" | "oo::class" | "oo::define" | "eval" | "uplevel" => &[],
            "set" | "lappend" | "append" => c.words.get(2..).unwrap_or(&[]),
            _ => &c.words[1..],
        };
        let mut named: Vec<(crate::parse::Word, bool)> = values.iter().map(|w| (w.clone(), true)).collect();
        if matches!(name, "eval" | "uplevel") {
            if let Some([list]) = c.words.last().and_then(|w| w.nested.first()).map(|s| &s.commands[..]) {
                if list.name() == Some("list") {
                    named.extend(list.words.get(1).map(|w| (w.clone(), false)));
                    // the words of the list are read here, not as values
                    self.run_lists.insert(list.start);
                }
            }
        }
        if name == "list" && self.run_lists.contains(&c.start) {
            named.retain(|(w, _)| c.words.get(1).is_none_or(|first| first.start != w.start));
        }
        for (w, value) in named {
            let Some(text) = w.literal.clone().filter(|t| t.starts_with("::") && t.len() > 2 && !t.contains(|c: char| c.is_whitespace())) else { continue };
            let (line, col) = self.position(w.start);
            self.model.sites.push(Site {
                name: text,
                namespace: self.namespace.clone(),
                args: 0,
                substitution: false,
                caller: self.caller,
                line,
                col,
                start_byte: w.start,
                end_byte: w.end,
                deferred: None,
                builtin: false,
                method: None,
                value,
            });
        }
    }

    /// the body of `oo::class create NAME` or `oo::define NAME`.
    fn class(&mut self, c: &Command, written: &str, body: &Script) {
        let name = qualify(&self.namespace, written);
        let (line_start, _) = self.position(c.start);
        let (line_end, _) = self.position(c.end.saturating_sub(1).max(c.start));
        self.model.namespaces.push(Namespace { name: name.clone(), line_start, line_end });
        let block = self.model.namespaces.len() - 1;
        let mut class = Class { name: name.clone(), superclasses: Vec::new(), namespace: self.namespace.clone(), dynamic: false };
        let mut members = Vec::new();
        for member in &body.commands {
            let lit = |i: usize| member.words.get(i).and_then(|w| w.literal.clone());
            match (member.name().unwrap_or(""), member.words.len()) {
                ("superclass" | "superclasses", _) => class.superclasses.extend(member.words[1..].iter().filter_map(|w| w.literal.clone()).flat_map(|w| list_words(&w)).filter(|w| !w.starts_with('-'))),
                ("mixin" | "filter" | "forward" | "renamemethod" | "deletemethod", _) => class.dynamic = true,
                ("method", 4) => members.extend(lit(1).map(|m| (m, member, 2, 3))),
                ("constructor", 3) => members.push(("constructor".to_owned(), member, 1, 2)),
                ("destructor", 2) => members.push(("destructor".to_owned(), member, 1, 1)),
                _ => {}
            }
        }
        self.model.classes.push(class);
        for (method, member, params, body) in members {
            let Some((_, script)) = member.deferred.iter().find(|(k, _)| *k == body) else { continue };
            let params: Vec<String> = if params == body { Vec::new() } else {
                member.words[params].literal.as_deref().map(list_words).unwrap_or_default().iter().filter_map(|p| list_words(p).into_iter().next()).collect()
            };
            let (line_start, _) = self.position(member.start);
            let (line_end, _) = self.position(member.words[body].end.saturating_sub(1).max(member.start));
            self.model.procs.push(Proc {
                name: format!("{name}::{method}"),
                namespace: name.clone(),
                block: Some(block),
                class: Some(name.clone()),
                defined_in: None,
                conditional: false,
                defaults: 0,
                variadic: params.last().is_some_and(|p| p == "args"),
                signature: format!("method {method} {{{}}}", params.join(" ")),
                params,
                uplevel: Vec::new(),
                line_start,
                line_end,
                complexity: Some(complexity(script)),
            });
            // the body runs in the namespace of the object: its commands are found in the global one
            let index = self.model.procs.len() - 1;
            let saved = (std::mem::replace(&mut self.namespace, "::".to_owned()), self.caller.replace(index), self.conditional, self.deferred.take());
            self.conditional = false;
            self.script(script);
            (self.namespace, self.caller, self.conditional, self.deferred) = saved;
        }
    }

    /// `oo::objdefine OBJECT …`: a method of the object alone is found before those of its class. The object of
    /// a variable of the procedure is no longer one of its class only; an object of the class being defined changes the class; of
    /// any other the names are kept for every object.
    fn object(&mut self, c: &Command) {
        let target = self.text(c.words[1].start, c.words[1].end);
        let variable = target.strip_prefix('$').map(|v| v.trim_start_matches('{').trim_end_matches('}').to_owned());
        if let Some(key) = variable.map(|v| (self.caller, v)) {
            if self.objects.contains_key(&key) {
                *self.words.entry(key).or_default() += 1;
                return;
            }
        }
        let class = self.caller.and_then(|p| self.model.procs[p].class.clone());
        if let (Some(class), true) = (class, target.contains("self")) {
            self.model.classes.iter_mut().filter(|k| k.name == class).for_each(|k| k.dynamic = true);
            return;
        }
        let literal = |c: &Command, i: usize| c.words.get(i).and_then(|w| w.literal.clone());
        let member = |c: &Command, at: usize| match literal(c, at).as_deref() {
            Some("method") => literal(c, at + 1).unwrap_or_else(|| "*".to_owned()),
            Some("export" | "unexport" | "variable") => String::new(),
            _ => "*".to_owned(),
        };
        let mut names: Vec<String> = match c.deferred.iter().find(|(k, _)| *k == 2) {
            Some((_, body)) if c.words.len() == 3 => body.commands.iter().map(|m| member(m, 0)).collect(),
            _ => vec![member(c, 2)],
        };
        names.retain(|n| !n.is_empty());
        self.model.objects.extend(names);
    }

    fn command(&mut self, c: &Command) {
        self.note_words(c);
        let Some(name) = c.name().map(str::to_owned) else {
            // `$x m …`
            let w = &c.words[0];
            let variable = self.text(w.start, w.end).strip_prefix('$').map(|v| v.trim_start_matches('{').trim_end_matches('}').to_owned())
                .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_alphanumeric() || c == '_'));
            let method = c.words.get(1).and_then(|w| w.literal.clone());
            if let (Some(variable), None) = (variable, self.deferred) {
                let (how, args, end) = if method.is_some() { ("object", c.words.len() - 2, c.words[1].end) } else { ("held", c.words.len() - 1, w.end) };
                let method = method.unwrap_or_default();
                let (line, col) = self.position(w.start);
                self.model.sites.push(Site {
                    name: format!("${variable} {method}"),
                    namespace: self.namespace.clone(),
                    args,
                    substitution: c.via == Via::Subst,
                    caller: self.caller,
                    line,
                    col,
                    start_byte: w.start,
                    end_byte: end,
                    deferred: None,
                    builtin: false,
                    method: Some(Method { how, name: method, class: None, variable: Some(variable) }),
                    value: false,
                });
            }
            self.nested(c);
            return;
        };
        let bare = name.strip_prefix("::").unwrap_or(&name).to_owned();
        // a deferred script is code only if the callee runs it: its sites, never its
        // definitions (procedures, namespaces, imports, renames) nor its commands for the SDC/EDA extractors
        let deferred = self.deferred.is_some();
        if deferred && matches!(bare.as_str(), "proc" | "namespace") {
            return;
        }
        if !deferred {
            let args: Vec<String> = c.words[1..].iter().map(|w| self.text(w.start, w.end).trim().to_owned()).collect();
            self.model.commands.push((name.clone(), args));
        }
        let lit = |i: usize| c.words.get(i).and_then(|w| w.literal.clone());
        let n = c.words.len();
        match bare.as_str() {
            _ if deferred => {}
            "proc" if n == 4 => return self.proc(c),
            "oo::class" if n == 4 && lit(1).as_deref() == Some("create") => {
                if let (Some(class), Some((_, body))) = (lit(2), c.deferred.iter().find(|(k, _)| *k == 3)) {
                    return self.class(c, &class, body);
                }
            }
            "oo::define" if n == 3 => {
                if let (Some(class), Some((_, body))) = (lit(1), c.deferred.iter().find(|(k, _)| *k == 2)) {
                    return self.class(c, &class, body);
                }
            }
            // `oo::define NAME method m {…} {…}`: one member, written without the braces
            "oo::define" if n > 3 => {
                if let Some(class) = lit(1) {
                    let deferred = c.deferred.iter().filter(|(k, _)| *k >= 2).map(|(k, s)| (k - 2, s.clone())).collect();
                    let member = Command { words: c.words[2..].to_vec(), deferred, ..c.clone() };
                    return self.class(c, &class, &Script { via: c.via.clone(), start: c.start, end: c.end, commands: vec![member] });
                }
            }
            "oo::objdefine" if n >= 3 => self.object(c),
            "namespace" if n == 4 && lit(1).as_deref() == Some("eval") => {
                if let Some(ns) = lit(2) {
                    return self.namespace_eval(c, &ns);
                }
            }
            "namespace" if n >= 2 => match lit(1).as_deref() {
                Some("import") => {
                    // without -force an import replaces no command of the namespace
                    let force = c.words[2..].iter().any(|w| w.literal.as_deref() == Some("-force"));
                    for w in &c.words[2..] {
                        if let Some(p) = &w.literal {
                            if p != "-force" {
                                let tail = p.rsplit("::").next().unwrap_or(p);
                                let name = qualify(&self.namespace, tail);
                                self.model.imports.push(Import { name, force, source: qualify(&self.namespace, p) });
                            }
                        }
                    }
                }
                Some("export") => {
                    let patterns: Vec<String> = c.words[2..].iter().filter_map(|w| w.literal.as_ref()).filter(|p| *p != "-clear").map(|p| qualify(&self.namespace, p)).collect();
                    self.model.exports.extend(patterns);
                }
                Some("path") => {
                    let ns = self.namespace.clone();
                    self.model.shadowing.push(format!("{ns}::*"));
                }
                _ => {}
            },
            "rename" if n == 3 => {
                for w in &c.words[1..3] {
                    if let Some(t) = &w.literal {
                        if !t.is_empty() {
                            self.model.dynamic.push(qualify(&self.namespace, t));
                        }
                    }
                }
            }
            "interp" if n >= 5 && lit(1).as_deref() == Some("alias") => {
                match lit(3) {
                    Some(t) => self.model.dynamic.push(qualify(&self.namespace, &t)),
                    // (an alias name without qualifiers is created in the global namespace, Tcl_CreateObjCommand)
                    None => self.dynamic_prefix(&c.words[3], "::"),
                }
            }
            "source" if n >= 2 => {
                if let Some(p) = lit(n - 1) {
                    self.model.sources.push(p);
                }
            }
            "package" if n >= 3 => match lit(1).as_deref() {
                Some("require") => {
                    if let Some(p) = c.words[2..].iter().filter_map(|w| w.literal.clone()).find(|p| !p.starts_with('-')) {
                        self.model.requires.push(p);
                    }
                }
                Some("provide") => {
                    if let Some(p) = lit(2) {
                        self.model.provides.push(p);
                    }
                }
                _ => {}
            },
            _ => {}
        }
        self.command_names(c, &bare);
        let builtin = BUILTINS.contains(&bare.as_str());
        let method = if builtin { None } else { self.method_of(c, &bare) };
        {
            let w = &c.words[0];
            let (line, col) = self.position(w.start);
            self.model.sites.push(Site {
                name: name.clone(),
                namespace: self.namespace.clone(),
                args: n - 1,
                substitution: c.via == Via::Subst,
                caller: self.caller,
                line,
                col,
                start_byte: w.start,
                end_byte: w.end,
                deferred: self.deferred,
                builtin,
                method,
                value: false,
            });
            // the braced arguments, sites of this command's argument
            let site = self.model.sites.len() - 1;
            for (k, script) in c.deferred.iter().filter(|_| !builtin) {
                let saved = (self.deferred.replace((site, *k)), self.conditional);
                self.conditional = true;
                self.script(script);
                (self.deferred, self.conditional) = saved;
            }
        }
        self.nested(c);
    }

    /// a command name made at run time from a literal prefix (`interp alias {} ui_$p …`, `proc
    /// ::ui_$p …`): every name with that prefix is dynamic (`::ui_*`).
    fn dynamic_prefix(&mut self, word: &crate::parse::Word, namespace: &str) {
        let text = self.text(word.start, word.end);
        let prefix: String = text.chars().take_while(|c| !matches!(c, '$' | '[' | '\\' | '{' | '"' | ' ')).collect();
        if !prefix.is_empty() && prefix.len() < text.len() && !prefix.ends_with(':') {
            self.model.dynamic.push(format!("{}*", qualify(namespace, &prefix)));
        }
    }

    fn uplevel_params(&self, script: &Script, params: &[String], out: &mut Vec<usize>) {
        for c in &script.commands {
            let name = c.name().map(|n| n.strip_prefix("::").unwrap_or(n)).unwrap_or("");
            if name == "proc" {
                continue;
            }
            if name == "uplevel" {
                let word = match c.words.len() {
                    2 => Some(&c.words[1]),
                    3 if c.words[1].literal.as_deref() == Some("1") => Some(&c.words[2]),
                    _ => None,
                };
                if let Some(w) = word {
                    let text = self.text(w.start, w.end);
                    if let Some(var) = text.strip_prefix('$') {
                        let var = var.trim_start_matches('{').trim_end_matches('}');
                        if let Some(i) = params.iter().position(|p| p == var && p != "args") {
                            out.push(i);
                        }
                    }
                }
            }
            for w in &c.words {
                for s in &w.nested {
                    self.uplevel_params(s, params, out);
                }
            }
        }
    }

    fn namespace_eval(&mut self, c: &Command, ns: &str) {
        let qualified = qualify(&self.namespace, ns);
        let (line_start, _) = self.position(c.start);
        let (line_end, _) = self.position(c.end.saturating_sub(1).max(c.start));
        self.model.namespaces.push(Namespace { name: qualified.clone(), line_start, line_end });
        let index = self.model.namespaces.len() - 1;
        let saved = (std::mem::replace(&mut self.namespace, qualified), self.block.replace(index));
        // the body runs now, in the namespace: not conditional by itself
        for s in &c.words[3].nested {
            self.script(s);
        }
        // substitutions in the other words run in the enclosing namespace
        self.namespace = saved.0.clone();
        for w in &c.words[..3] {
            for s in &w.nested {
                self.script(s);
            }
        }
        self.namespace = saved.0;
        self.block = saved.1;
    }

    fn proc(&mut self, c: &Command) {
        let Some(name) = c.words[1].literal.clone() else {
            let namespace = self.namespace.clone();
            self.dynamic_prefix(&c.words[1], &namespace);
            self.nested(c);
            return;
        };
        let qualified = qualify(&self.namespace, &name);
        let body_namespace = match qualified.rsplit_once("::") {
            Some(("", _)) => "::".to_owned(),
            Some((ns, _)) => ns.to_owned(),
            None => "::".to_owned(),
        };
        let mut params = Vec::new();
        let mut defaults = 0;
        if let Some(list) = &c.words[2].literal {
            for p in list_words(list) {
                let mut parts = list_words(&p);
                if parts.len() >= 2 {
                    defaults += 1;
                }
                if !parts.is_empty() {
                    params.push(parts.remove(0));
                }
            }
        }
        let variadic = params.last().is_some_and(|p| p == "args");
        // `uplevel ?1? $param` anywhere in the body (not in a nested proc)
        let mut uplevel = Vec::new();
        for s in c.words[3].nested.iter().filter(|s| s.via == Via::Script) {
            self.uplevel_params(s, &params, &mut uplevel);
        }
        uplevel.sort();
        uplevel.dedup();
        let (line_start, _) = self.position(c.start);
        let body = &c.words[3];
        let end = c.words[3].end;
        let (line_end, _) = self.position(end.saturating_sub(1).max(c.start));
        let signature = format!("proc {} {{{}}}", name, c.words[2].literal.clone().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" "));
        let complexity = body.nested.iter().find(|s| s.via == Via::Script).map(complexity);
        self.model.procs.push(Proc {
            name: qualified,
            namespace: body_namespace.clone(),
            block: self.block,
            class: None,
            defined_in: self.caller,
            conditional: self.conditional || self.caller.is_some(),
            params,
            defaults,
            variadic,
            uplevel,
            line_start,
            line_end,
            signature,
            complexity,
        });
        let index = self.model.procs.len() - 1;
        let saved = (std::mem::replace(&mut self.namespace, body_namespace), self.caller.replace(index), self.conditional);
        self.conditional = false;
        for s in &body.nested {
            if s.via == Via::Script {
                self.script(s);
            }
        }
        self.namespace = saved.0;
        self.caller = saved.1;
        self.conditional = saved.2;
        // substitutions in the name and argument words run where `proc` runs
        for w in &c.words[..3] {
            for s in &w.nested {
                self.script(s);
            }
        }
    }
}

/// The elements of a Tcl list given as text (braces and quotes group).
pub fn list_words(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let space = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
    while i < b.len() {
        while i < b.len() && space(b[i]) {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        match b[i] {
            b'{' => {
                let mut level = 0;
                let start = i;
                while i < b.len() {
                    match b[i] {
                        b'\\' => i += 1,
                        b'{' => level += 1,
                        b'}' => {
                            level -= 1;
                            if level == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
                out.push(String::from_utf8_lossy(&b[start + 1..i.min(b.len())]).into_owned());
                i += 1;
            }
            b'"' => {
                let start = i + 1;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                out.push(String::from_utf8_lossy(&b[start..i.min(b.len())]).into_owned());
                i += 1;
            }
            _ => {
                let start = i;
                while i < b.len() && !space(b[i]) {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                out.push(String::from_utf8_lossy(&b[start..i.min(b.len())]).into_owned());
            }
        }
    }
    out
}

/// Cyclomatic complexity of a procedure body, counted as the previous visitor did: a branch
/// per `if` and `elseif`, a loop per `while`/`for`/`foreach`, a handler per `catch`, with
/// the nesting of these commands.
fn complexity(body: &Script) -> ComplexityMetrics {
    fn visit(script: &Script, builder: &mut ComplexityBuilder) {
        for c in &script.commands {
            let name = c.name().map(|n| n.strip_prefix("::").unwrap_or(n)).unwrap_or("");
            let control = matches!(name, "if" | "while" | "for" | "foreach" | "catch");
            match name {
                "if" => {
                    builder.add_branch();
                    for _ in c.words.iter().filter(|w| w.literal.as_deref() == Some("elseif")) {
                        builder.add_branch();
                    }
                }
                "while" | "for" | "foreach" => builder.add_loop(),
                "catch" => builder.add_exception_handler(),
                _ => {}
            }
            if control {
                builder.enter_scope();
            }
            for w in &c.words {
                for s in &w.nested {
                    visit(s, builder);
                }
            }
            if control {
                builder.exit_scope();
            }
        }
    }
    let mut builder = ComplexityBuilder::new();
    visit(body, &mut builder);
    builder.build()
}

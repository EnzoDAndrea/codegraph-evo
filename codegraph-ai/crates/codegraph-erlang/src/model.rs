// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// module, exports,
// imports, includes, behaviours, records, functions per (name, arity) and call sites of an
// Erlang file from the tree-sitter-erlang AST, with the site rules of the reference
// parser (OTP epp_dodger/erl_syntax, macros unexpanded): `f(...)`, `m:f(...)` with literal
// atoms, `fun f/N`, `fun m:f/N`; macro applications and calls through variables are not
// sites. In-file resolution: functions of the module (a remote call to the module itself
// included); the rest is left to the cross-file bindings or stays unresolved.

use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Debug, Clone)]
pub struct Function {
    pub name: String,
    pub arity: usize,
    pub clauses: usize,
    pub line_start: usize,
    pub line_end: usize,
    pub exported: bool,
    pub signature: String,
    pub complexity: Option<ComplexityMetrics>,
}

#[derive(Debug, Clone)]
pub struct Record {
    pub name: String,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Debug, Clone)]
pub struct Directive {
    pub kind: &'static str,
    pub target: String,
    /// `-import(m, [f/1])`: the functions imported.
    pub functions: Vec<(String, usize)>,
    pub line: usize,
}

#[derive(Debug, Clone)]
pub struct Site {
    pub caller: usize,
    pub kind: &'static str,
    pub module: Option<String>,
    pub name: String,
    pub arity: usize,
    pub line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub resolution: Result<usize, &'static str>,
}

/// a type (`-type`/`-opaque`/`-nominal`) or a behaviour callback (`-callback`), one per arity.
/// Kept apart from `functions`: never a resolution target, in the file or across files.
#[derive(Debug, Clone)]
pub struct Declaration {
    /// type | opaque | nominal | callback
    pub kind: &'static str,
    pub name: String,
    pub arity: usize,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
}

impl Declaration {
    pub fn is_type(&self) -> bool {
        self.kind != "callback"
    }
}

#[derive(Debug, Default)]
pub struct Model {
    pub declarations: Vec<Declaration>,
    /// `-export_type([t/0])`: the exported types (visibility).
    pub exported_types: Vec<(String, usize)>,
    pub module: Option<String>,
    pub exports: Vec<(String, usize)>,
    pub export_all: bool,
    pub functions: Vec<Function>,
    pub records: Vec<Record>,
    pub behaviours: Vec<String>,
    pub directives: Vec<Directive>,
    pub sites: Vec<Site>,
    /// the macros the file defines
    pub defines: Vec<Define>,
    /// `?M(…)` in a function: (caller, macro, number of arguments, line, start, end). Not sites: a
    /// macro is no function; the functions its text calls are found across files.
    pub macro_calls: Vec<(usize, String, usize, usize, usize, usize)>,
}

/// `-define(NAME, …)`, `-define(NAME(…), …)`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Define {
    pub name: String,
    pub arity: Option<usize>,
    /// the text is an atom
    pub atom: Option<String>,
    /// the calls of the text: (module, `?M` for a macro; function; arity)
    pub calls: Vec<(Option<String>, String, usize)>,
    /// inside `-ifdef`, or defined again after `-undef`
    pub conditional: bool,
}

fn field<'n>(node: Node<'n>, name: &str) -> Option<Node<'n>> {
    let mut cursor = node.walk();
    let found = node.children_by_field_name(name, &mut cursor).find(|c| c.is_named());
    found
}

fn fields<'n>(node: Node<'n>, name: &str) -> Vec<Node<'n>> {
    let mut cursor = node.walk();
    node.children_by_field_name(name, &mut cursor).filter(|c| c.is_named() && c.kind() != "comment").collect()
}

fn named<'n>(node: Node<'n>) -> Vec<Node<'n>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect()
}

struct Walker<'a> {
    source: &'a [u8],
    model: Model,
    index: HashMap<(String, usize), usize>,
    /// Depth of `-ifdef`/`-ifndef`/`-if` sections around the current form.
    conditional: usize,
}

pub fn analyze(root: Node, source: &[u8]) -> Model {
    let mut walker = Walker { source, model: Model::default(), index: HashMap::new(), conditional: 0 };
    for form in named(root) {
        walker.form(form);
    }
    let mut model = walker.model;
    let exports = model.exports.clone();
    for f in &mut model.functions {
        f.exported = model.export_all || exports.iter().any(|(n, a)| *n == f.name && *a == f.arity);
    }
    resolve(&mut model);
    model
}

/// the macro of a `-define` form read on its own.
pub fn define(root: Node, source: &[u8], module: Option<&str>, conditional: bool) -> Vec<Define> {
    let mut walker = Walker { source, model: Model { module: module.map(str::to_owned), ..Model::default() }, index: HashMap::new(), conditional: usize::from(conditional) };
    let broken = root.has_error();
    for form in named(root).into_iter().filter(|f| f.kind() == "pp_define") {
        walker.define(form);
    }
    // a text the grammar does not read whole is not known
    for d in &mut walker.model.defines {
        d.conditional |= broken;
    }
    walker.model.defines
}

impl<'a> Walker<'a> {
    fn text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    /// Atom value: `'quoted atom'` without quotes, escapes decoded.
    fn atom(&self, node: Node) -> String {
        let text = self.text(node);
        match text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
            Some(inner) => unescape(inner),
            None => text,
        }
    }

    fn line(node: Node) -> usize {
        node.start_position().row + 1
    }

    fn fa(&self, node: Node) -> Option<(String, usize)> {
        // `?MODULE/0` names a function named by a macro
        let name = field(node, "fun").filter(|n| matches!(n.kind(), "atom" | "macro_call_expr"))?;
        let arity = field(node, "arity").and_then(|a| field(a, "value")).filter(|v| v.kind() == "integer")?;
        let name = if name.kind() == "atom" { self.atom(name) } else { self.text(name).split_whitespace().collect::<Vec<_>>().join(" ") };
        Some((name, self.text(arity).parse().ok()?))
    }

    fn form(&mut self, form: Node) {
        match form.kind() {
            "module_attribute" => self.model.module = field(form, "name").map(|n| self.atom(n)),
            "export_attribute" => {
                let funs: Vec<(String, usize)> = fields(form, "funs").into_iter().filter_map(|f| self.fa(f)).collect();
                self.model.exports.extend(funs);
            }
            "export_type_attribute" => {
                let types: Vec<(String, usize)> = fields(form, "types").into_iter().filter_map(|f| self.fa(f)).collect();
                self.model.exported_types.extend(types);
            }
            "import_attribute" => {
                if let Some(module) = field(form, "module").filter(|m| m.kind() == "atom") {
                    let functions: Vec<(String, usize)> = fields(form, "funs").into_iter().filter_map(|f| self.fa(f)).collect();
                    let target = self.atom(module);
                    self.model.directives.push(Directive { kind: "import", target, functions, line: Self::line(form) });
                }
            }
            "pp_include" | "pp_include_lib" => {
                let kind = if form.kind() == "pp_include" { "include" } else { "include_lib" };
                let file: String = fields(form, "file").iter().map(|f| self.text(*f).trim_matches('"').to_string()).collect();
                self.model.directives.push(Directive { kind, target: file, functions: Vec::new(), line: Self::line(form) });
            }
            "behaviour_attribute" => {
                if let Some(name) = field(form, "name") {
                    let name = self.atom(name);
                    self.model.behaviours.push(name.clone());
                    self.model.directives.push(Directive { kind: "behaviour", target: name, functions: Vec::new(), line: Self::line(form) });
                }
            }
            "pp_ifdef" | "pp_ifndef" | "pp_if" => self.conditional += 1,
            "pp_endif" => self.conditional = self.conditional.saturating_sub(1),
            // `-compile(export_all)` inside `-ifdef(TEST)` exports only in test builds.
            "compile_options_attribute" => {
                if self.conditional == 0 && self.text(form).contains("export_all") {
                    self.model.export_all = true;
                }
            }
            "record_decl" => {
                if let Some(name) = field(form, "name") {
                    let name = self.atom(name);
                    self.model.records.push(Record { name, line_start: Self::line(form), line_end: form.end_position().row + 1 });
                }
            }
            "fun_decl" => self.function(form),
            "type_alias" | "opaque" | "nominal" => {
                let Some(head) = field(form, "name") else { return };
                let Some(name) = field(head, "name").filter(|n| n.kind() == "atom") else { return };
                let arity = field(head, "args").map(|a| named(a).len()).unwrap_or(0);
                let kind = match form.kind() {
                    "type_alias" => "type",
                    "opaque" => "opaque",
                    _ => "nominal",
                };
                self.declaration(form, kind, self.atom(name), arity);
            }
            // `-callback f(A) -> R; (A, B) -> R.`: one declaration per arity of its signatures.
            "callback" if field(form, "module").is_none() => {
                let Some(name) = field(form, "fun").filter(|n| n.kind() == "atom") else { return };
                let name = self.atom(name);
                let mut arities: Vec<usize> = Vec::new();
                for sig in fields(form, "sigs") {
                    let arity = field(sig, "args").map(|a| named(a).len()).unwrap_or(0);
                    if !arities.contains(&arity) {
                        arities.push(arity);
                    }
                }
                for arity in arities {
                    self.declaration(form, "callback", name.clone(), arity);
                }
            }
            _ => {}
        }
    }

    fn declaration(&mut self, form: Node, kind: &'static str, name: String, arity: usize) {
        let signature = self.text(form).lines().next().unwrap_or("").trim().to_string();
        self.model.declarations.push(Declaration {
            kind, name, arity, line_start: Self::line(form), line_end: form.end_position().row + 1, signature,
        });
    }

    fn function(&mut self, form: Node) {
        // a form that is a macro application (`?tc(client).`) is not a clause of `tc`
        for clause in fields(form, "clause").into_iter().filter(|c| c.kind() == "function_clause") {
            // a clause named by a macro (`?MODULE() ->`) keeps the macro text, as the
            // reference reads it without expanding macros
            let Some(name) = field(clause, "name").filter(|n| matches!(n.kind(), "atom" | "macro_call_expr")) else { continue };
            let name = if name.kind() == "atom" { self.atom(name) } else { self.text(name).split_whitespace().collect::<Vec<_>>().join(" ") };
            let arity = field(clause, "args").map(|a| named(a).len()).unwrap_or(0);
            let key = (name.clone(), arity);
            let index = match self.index.get(&key) {
                Some(&index) => {
                    let f = &mut self.model.functions[index];
                    f.clauses += 1;
                    f.line_end = f.line_end.max(form.end_position().row + 1);
                    index
                }
                None => {
                    let signature = self.text(clause).lines().next().unwrap_or("").trim().to_string();
                    self.model.functions.push(Function {
                        name, arity, clauses: 1, line_start: Self::line(form), line_end: form.end_position().row + 1, exported: false,
                        signature, complexity: None,
                    });
                    let index = self.model.functions.len() - 1;
                    self.index.insert(key, index);
                    index
                }
            };
            let mut builder = ComplexityBuilder::new();
            complexity(clause, &mut builder);
            let metrics = builder.build();
            let f = &mut self.model.functions[index];
            f.complexity = Some(match f.complexity.take() {
                // Clauses are alternatives: each beyond the first is a branch.
                Some(mut previous) => {
                    previous.cyclomatic_complexity += metrics.cyclomatic_complexity;
                    previous.branches += metrics.branches + 1;
                    previous
                }
                None => metrics,
            });
            for child in named(clause) {
                if field(clause, "name").is_some_and(|n| n.id() == child.id()) {
                    continue;
                }
                self.walk(child, index);
            }
        }
    }

    fn define(&mut self, form: Node) {
        let Some(head) = field(form, "lhs") else { return };
        let Some(name) = field(head, "name").map(|n| self.text(n)) else { return };
        let arity = field(head, "args").map(|a| named(a).len());
        let body = field(form, "replacement");
        let mut calls = Vec::new();
        let mut stack: Vec<Node> = body.into_iter().collect();
        while let Some(n) = stack.pop() {
            if n.kind() == "call" {
                let count = field(n, "args").map(|a| named(a).len()).unwrap_or(0);
                match field(n, "expr") {
                    Some(e) if e.kind() == "atom" => calls.push((None, self.atom(e), count)),
                    Some(e) if e.kind() == "remote" => {
                        if let (Some(module), Some(f)) = (self.remote_module(e, n), field(e, "fun").filter(|f| f.kind() == "atom")) {
                            calls.push((Some(module), self.atom(f), count));
                        }
                    }
                    _ => {}
                }
            }
            stack.extend(named(n));
        }
        let atom = body.and_then(|b| match b.kind() {
            "atom" => Some(self.atom(b)),
            "macro_call_expr" if self.text(b) == "?MODULE" => Some("?MODULE".to_owned()),
            _ => None,
        });
        self.model.defines.push(Define { name, arity, atom, calls, conditional: self.conditional > 0 });
    }

    /// the module of a remote call: an atom, `?MODULE`, `?M` (kept with its `?`), a variable bound
    /// once to an atom.
    fn remote_module(&self, remote: Node, at: Node) -> Option<String> {
        let module = field(remote, "module").and_then(|m| field(m, "module"))?;
        self.module_name(module, at)
    }

    fn module_name(&self, module: Node, at: Node) -> Option<String> {
        match module.kind() {
            "atom" => Some(self.atom(module)),
            "macro_call_expr" if field(module, "args").is_none() => match self.text(module).as_str() {
                "?MODULE" => self.model.module.clone(),
                written => Some(written.to_owned()),
            },
            "var" => {
                let name = self.text(module);
                let mut clause = at;
                while clause.kind() != "function_clause" {
                    clause = clause.parent()?;
                }
                let mut values = Vec::new();
                self.bound(clause, &name, &mut values);
                match values[..] {
                    [Some(value)] => Some(self.atom(value)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// What binds a variable below a node: the atom of `V = atom`, `None` for any other pattern that names it.
    fn bound<'n>(&self, node: Node<'n>, name: &str, out: &mut Vec<Option<Node<'n>>>) {
        let mentions = |n: Node| {
            let mut stack = vec![n];
            while let Some(n) = stack.pop() {
                if n.kind() == "var" && self.text(n) == name {
                    return true;
                }
                stack.extend(named(n));
            }
            false
        };
        let pattern = match node.kind() {
            "match_expr" | "generator" | "b_generator" | "map_generator" => field(node, "lhs"),
            "cr_clause" => field(node, "pat"),
            "function_clause" | "fun_clause" => field(node, "args"),
            _ => None,
        };
        if let Some(pattern) = pattern.filter(|p| mentions(*p)) {
            out.push(field(node, "rhs").filter(|r| node.kind() == "match_expr" && pattern.kind() == "var" && r.kind() == "atom"));
        }
        for child in named(node) {
            self.bound(child, name, out);
        }
    }

    fn walk(&mut self, node: Node, caller: usize) {
        match node.kind() {
            "call" => {
                let arity = field(node, "args").map(|a| named(a).len()).unwrap_or(0);
                if let Some(expr) = field(node, "expr") {
                    match expr.kind() {
                        "atom" => {
                            let name = self.atom(expr);
                            // `apply(m, f, [A, B])` calls m:f/2; `spawn(m, f, [A])` names it
                            if let ("apply" | "spawn" | "spawn_link" | "spawn_monitor", Some([module, function, list])) = (name.as_str(), field(node, "args").map(named).as_deref()) {
                                if let (Some(module), "atom", "list") = (self.module_name(*module, node), function.kind(), list.kind()) {
                                    let f = self.atom(*function);
                                    let kind = if name == "apply" { "remote" } else { "capture" };
                                    self.site(caller, kind, Some(module), f, named(*list).len(), *function, *function);
                                }
                            }
                            self.site(caller, "local", None, name, arity, node, expr);
                        }
                        "remote" => {
                            let module = self.remote_module(expr, node);
                            let function = field(expr, "fun").filter(|f| f.kind() == "atom");
                            if let (Some(module), Some(function)) = (module, function) {
                                let function = self.atom(function);
                                self.site(caller, "remote", Some(module), function, arity, node, expr);
                            }
                        }
                        _ => {}
                    }
                }
                for child in named(node) {
                    if field(node, "expr").is_some_and(|e| e.id() == child.id() && e.kind() == "atom") {
                        continue;
                    }
                    self.walk(child, caller);
                }
            }
            "internal_fun" => {
                let name = field(node, "fun").filter(|n| n.kind() == "atom");
                let arity = field(node, "arity").and_then(|a| field(a, "value")).filter(|v| v.kind() == "integer");
                if let (Some(name), Some(arity)) = (name, arity) {
                    let (name, arity) = (self.atom(name), self.text(arity).parse().unwrap_or(0));
                    self.site(caller, "capture", None, name, arity, node, node);
                }
            }
            "external_fun" => {
                let module = field(node, "module").and_then(|m| field(m, "name")).and_then(|m| self.module_name(m, node));
                let name = field(node, "fun").filter(|n| n.kind() == "atom");
                let arity = field(node, "arity").and_then(|a| field(a, "value")).filter(|v| v.kind() == "integer");
                if let (Some(module), Some(name), Some(arity)) = (module, name, arity) {
                    let (name, arity) = (self.atom(name), self.text(arity).parse().unwrap_or(0));
                    self.site(caller, "capture", Some(module), name, arity, node, node);
                }
            }
            "macro_call_expr" => {
                // `?M(Args)`: not a site; the arguments may call.
                if let Some(args) = field(node, "args") {
                    if let Some(name) = field(node, "name") {
                        self.model.macro_calls.push((caller, self.text(name), named(args).len(), Self::line(node), node.start_byte(), node.end_byte()));
                    }
                    self.walk(args, caller);
                }
            }
            _ => {
                for child in named(node) {
                    self.walk(child, caller);
                }
            }
        }
    }

    fn site(&mut self, caller: usize, kind: &'static str, module: Option<String>, name: String, arity: usize, node: Node, at: Node) {
        self.model.sites.push(Site {
            caller, kind, module, name, arity, line: Self::line(at), start_byte: node.start_byte(), end_byte: node.end_byte(),
            resolution: Err("unresolved"),
        });
    }
}

fn complexity(node: Node, builder: &mut ComplexityBuilder) {
    match node.kind() {
        "case_expr" | "if_expr" | "receive_expr" | "try_expr" => builder.enter_scope(),
        "cr_clause" | "if_clause" => builder.add_branch(),
        "catch_clause" => builder.add_exception_handler(),
        _ => {}
    }
    if node.kind() == "binary_op_expr" {
        let mut cursor = node.walk();
        let logical = node.children(&mut cursor).any(|c| matches!(c.kind(), "andalso" | "orelse"));
        if logical {
            builder.add_logical_operator();
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        complexity(child, builder);
    }
    if matches!(node.kind(), "case_expr" | "if_expr" | "receive_expr" | "try_expr") {
        builder.exit_scope();
    }
}

fn resolve(model: &mut Model) {
    let own = model.module.clone();
    let index: HashMap<(&str, usize), usize> =
        model.functions.iter().enumerate().map(|(i, f)| ((f.name.as_str(), f.arity), i)).collect();
    let resolutions: Vec<Result<usize, &'static str>> = model
        .sites
        .iter()
        .map(|site| match &site.module {
            None => match index.get(&(site.name.as_str(), site.arity)) {
                Some(&f) => Ok(f),
                None => {
                    let imported = model.directives.iter().any(|d| d.kind == "import" && d.functions.iter().any(|(n, a)| *n == site.name && *a == site.arity));
                    Err(if imported { "imported" } else { "bif_or_unknown" })
                }
            },
            Some(module) if Some(module) == own.as_ref() => index.get(&(site.name.as_str(), site.arity)).copied().ok_or("not_in_module"),
            Some(_) => Err("other_module"),
        })
        .collect();
    for (site, resolution) in model.sites.iter_mut().zip(resolutions) {
        site.resolution = resolution;
    }
}

/// the escapes of an Erlang quoted atom: `\b \d \e \f \n \r \s \t \v`, `\^c`, octal `\ooo`,
/// `\xHH`, `\x{H…}`; any other escaped character stands for itself.
fn unescape(inner: &str) -> String {
    let chars: Vec<char> = inner.chars().collect();
    let mut out = String::with_capacity(inner.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '\\' || i + 1 == chars.len() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let c = chars[i + 1];
        i += 2;
        match c {
            'b' => out.push('\u{8}'),
            'd' => out.push('\u{7f}'),
            'e' => out.push('\u{1b}'),
            'f' => out.push('\u{c}'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            's' => out.push(' '),
            't' => out.push('\t'),
            'v' => out.push('\u{b}'),
            '^' if i < chars.len() => {
                out.push(char::from_u32(chars[i] as u32 % 32).unwrap_or(chars[i]));
                i += 1;
            }
            '0'..='7' => {
                let mut value = c.to_digit(8).unwrap();
                for _ in 0..2 {
                    match chars.get(i).and_then(|d| d.to_digit(8)) {
                        Some(d) => {
                            value = value * 8 + d;
                            i += 1;
                        }
                        None => break,
                    }
                }
                out.push(char::from_u32(value).unwrap_or('\u{fffd}'));
            }
            'x' if chars.get(i) == Some(&'{') => {
                let end = chars[i..].iter().position(|c| *c == '}').map(|p| i + p);
                match end.and_then(|e| u32::from_str_radix(&chars[i + 1..e].iter().collect::<String>(), 16).ok().map(|v| (e, v))) {
                    Some((e, value)) => {
                        out.push(char::from_u32(value).unwrap_or('\u{fffd}'));
                        i = e + 1;
                    }
                    None => out.push('x'),
                }
            }
            'x' => {
                let hex: String = chars[i..].iter().take(2).take_while(|c| c.is_ascii_hexdigit()).collect();
                match u32::from_str_radix(&hex, 16) {
                    Ok(value) if hex.len() == 2 => {
                        out.push(char::from_u32(value).unwrap_or('\u{fffd}'));
                        i += 2;
                    }
                    _ => out.push('x'),
                }
            }
            other => out.push(other),
        }
    }
    out
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// modules, functions per
// (module, name, arity), directives and call sites of an Elixir file from the
// tree-sitter-elixir AST, with the site rules of the reference AST
// (`Code.string_to_quoted`), and in-file resolution: local functions of the module, then
// a unique function of an imported module of the same file; the rest is left to the
// cross-file bindings or stays an explicit unresolved site.

use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Debug, Clone)]
pub struct Module {
    pub name: String,
    pub kind: &'static str,
    pub line_start: usize,
    pub line_end: usize,
    pub parent: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Function {
    pub module: Option<usize>,
    pub name: String,
    pub arity: usize,
    pub arity_min: usize,
    pub kind: String,
    pub clauses: usize,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    pub complexity: Option<ComplexityMetrics>,
}

impl Function {
    pub fn is_public(&self) -> bool {
        matches!(self.kind.as_str(), "def" | "defmacro" | "defguard" | "defdelegate")
    }
    pub fn accepts(&self, arity: usize) -> bool {
        self.arity_min <= arity && arity <= self.arity
    }
}

#[derive(Debug, Clone)]
pub struct Directive {
    pub module: Option<usize>,
    /// Enclosing function (lexical scope), if the directive is inside one.
    pub function: Option<usize>,
    pub kind: &'static str,
    /// Expanded target module (`alias A.{B, C}` gives one directive per module).
    pub target: String,
    /// Name the alias binds (`alias A.B` → `B`, `as: C` → `C`).
    pub alias: Option<String>,
    pub only: Option<Vec<(String, usize)>>,
    pub except: Vec<(String, usize)>,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Local,
    /// Module as written (`D`, `A.B`, `:ets`, `__MODULE__` expanded) and as expanded with
    /// the aliases in scope.
    Remote { written: String, expanded: String },
}

#[derive(Debug, Clone)]
pub struct Site {
    pub module: Option<usize>,
    pub caller: Option<usize>,
    pub name: String,
    pub arity: usize,
    pub kind: &'static str,
    pub target: Target,
    pub line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub resolution: Result<usize, &'static str>,
}

/// a typespec declaration (`@type`/`@typep`/`@opaque`, `@callback`/`@macrocallback`). Kept apart
/// from `functions`: never a resolution target, in the file or across files.
#[derive(Debug, Clone)]
pub struct Declaration {
    pub module: Option<usize>,
    /// type | typep | opaque | callback | macrocallback
    pub kind: &'static str,
    pub name: String,
    pub arity: usize,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
}

impl Declaration {
    pub fn is_type(&self) -> bool {
        matches!(self.kind, "type" | "typep" | "opaque")
    }
}

/// a module attribute that annotates the module (`@behaviour`, `@derive`) or the
/// next function definition of its module (`@impl`, `@doc`, `@spec`, `@deprecated`, `@decorate`).
#[derive(Debug, Clone)]
pub struct Annotation {
    pub module: Option<usize>,
    /// The annotated function; `None`: the module.
    pub function: Option<usize>,
    /// `@impl`, `@behaviour`, …
    pub name: String,
    /// The module the attribute names (`@behaviour B`, `@impl B`, `@derive P`), aliases expanded by `resolve`.
    pub target: Option<String>,
    pub line: usize,
}

#[derive(Debug, Default)]
pub struct Model {
    pub modules: Vec<Module>,
    pub functions: Vec<Function>,
    pub directives: Vec<Directive>,
    pub sites: Vec<Site>,
    pub declarations: Vec<Declaration>,
    /// `def`s written inside `quote` (injected into the module that expands the macro), per
    /// (module of the quote, name, arity). Searchable only: never a resolution target, their bodies are not read.
    pub quoted: Vec<Function>,
    pub annotations: Vec<Annotation>,
    /// the imports a module writes in the code its `__using__` returns: every module that uses it
    /// has them (module, target, only, except).
    pub using_imports: Vec<Directive>,
}

const SPECIAL: &[&str] = &[
    "__CALLER__", "__DIR__", "__ENV__", "__MODULE__", "__STACKTRACE__", "__aliases__", "__block__", "__cursor__", "alias", "case",
    "cond", "fn", "for", "import", "quote", "receive", "require", "super", "try", "unquote", "unquote_splicing", "with", "use",
];
const DEFINITIONS: &[&str] = &[
    "def", "defp", "defmacro", "defmacrop", "defguard", "defguardp", "defdelegate", "defmodule", "defprotocol", "defimpl", "defstruct",
    "defexception", "defoverridable", "defrecord", "defrecordp",
];
const DEF_KINDS: &[&str] = &["def", "defp", "defmacro", "defmacrop", "defguard", "defguardp", "defdelegate"];
const TYPESPECS: &[&str] = &["spec", "type", "typep", "opaque", "callback", "macrocallback"];
/// Named operators that are calls in the reference AST shape (`not`, `and`, `in`, ...).
const WORD_OPERATORS: &[&str] = &["and", "or", "not", "in", "when"];

/// The named node of a field: a parenthesized operand also tags its `(`/`)` tokens.
fn field<'n>(node: Node<'n>, name: &str) -> Option<Node<'n>> {
    let mut cursor = node.walk();
    let found = node.children_by_field_name(name, &mut cursor).find(|c| c.is_named());
    found
}

struct Env {
    module: Option<usize>,
    caller: Option<usize>,
}

struct Walker<'a> {
    source: &'a [u8],
    model: Model,
    /// (module, name, arity) → function index.
    index: HashMap<(Option<usize>, String, usize), usize>,
    /// function attributes waiting for the next definition of their module.
    pending: Vec<Annotation>,
    /// (module, attribute) → the module it was last set to (`None`: another value)
    attributes: HashMap<(Option<usize>, String), Option<String>>,
    /// the node of the definition being read
    body: Option<usize>,
}

const MODULE_ATTRIBUTES: &[&str] = &["behaviour", "behavior", "derive"];
const FUNCTION_ATTRIBUTES: &[&str] = &["impl", "doc", "spec", "deprecated", "decorate"];

pub fn analyze(root: Node, source: &[u8]) -> Model {
    let mut walker = Walker { source, model: Model::default(), index: HashMap::new(), pending: Vec::new(), attributes: HashMap::new(), body: None };
    walker.walk(root, &Env { module: None, caller: None }, false);
    let mut model = walker.model;
    resolve(&mut model);
    model
}

impl<'a> Walker<'a> {
    fn text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    fn line(node: Node) -> usize {
        node.start_position().row + 1
    }

    fn named_children<'n>(node: Node<'n>) -> Vec<Node<'n>> {
        let mut cursor = node.walk();
        node.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect()
    }

    fn child_of_kind<'n>(node: Node<'n>, kind: &str) -> Option<Node<'n>> {
        Self::named_children(node).into_iter().find(|c| c.kind() == kind)
    }

    fn operator(&self, node: Node) -> String {
        node.child_by_field_name("operator").map(|o| self.text(o)).unwrap_or_else(|| {
            let mut cursor = node.walk();
            let found = node.children(&mut cursor).find(|c| !c.is_named()).map(|o| self.text(o));
            found.unwrap_or_default()
        })
    }

    fn module_name(&self, env: &Env) -> Option<String> {
        env.module.map(|m| self.model.modules[m].name.clone())
    }

    /// A module expression as written: `A.B`, `__MODULE__` (expanded), `:ets`.
    fn module_text(&self, node: Node, env: &Env) -> Option<String> {
        match node.kind() {
            "alias" => Some(self.text(node).split_whitespace().collect()),
            "atom" => Some(self.text(node)),
            "identifier" if self.text(node) == "__MODULE__" => Some(self.module_name(env).unwrap_or_else(|| "__MODULE__".into())),
            // `__MODULE__.X`: a dot whose left side is `__MODULE__`.
            "dot" => {
                let left = field(node, "left")?;
                let right = field(node, "right")?;
                if right.kind() != "alias" {
                    return None;
                }
                Some(format!("{}.{}", self.module_text(left, env)?, self.text(right)))
            }
            _ => None,
        }
    }

    /// Arguments of a call: the expressions of `arguments`, plus a do-block as a keyword list.
    fn call_arguments<'n>(node: Node<'n>) -> (Vec<Node<'n>>, Option<Node<'n>>) {
        let args = Self::child_of_kind(node, "arguments").map(Self::named_children).unwrap_or_default();
        (args, Self::child_of_kind(node, "do_block"))
    }

    fn walk_all(&mut self, nodes: &[Node], env: &Env) {
        for node in nodes {
            self.walk(*node, env, false);
        }
    }

    fn walk(&mut self, node: Node, env: &Env, pipe: bool) {
        match node.kind() {
            "call" => self.call(node, env, pipe),
            "binary_operator" => {
                let operator = self.operator(node);
                let left = field(node, "left");
                let right = field(node, "right");
                match operator.as_str() {
                    "|>" => {
                        if let Some(left) = left {
                            self.walk(left, env, false);
                        }
                        if let Some(right) = right {
                            self.walk(right, env, true);
                        }
                    }
                    // Type side of `::` (bitstring modifiers, typespecs) holds no calls.
                    "::" => {
                        if let Some(left) = left {
                            self.walk(left, env, false);
                        }
                    }
                    _ => {
                        for child in [left, right].into_iter().flatten() {
                            self.walk(child, env, false);
                        }
                    }
                }
            }
            "unary_operator" => {
                let operator = self.operator(node);
                let Some(operand) = field(node, "operand") else { return };
                match operator.as_str() {
                    "@" => {
                        // Attribute name is not a site; typespec attributes hold no calls.
                        if operand.kind() == "call" {
                            let name = field(operand, "target").map(|t| self.text(t)).unwrap_or_default();
                            // `@mod M`
                            if env.caller.is_none() {
                                let value = Self::call_arguments(operand).0.first().and_then(|v| self.module_text(*v, env));
                                let accumulated = self.attributes.contains_key(&(env.module, name.clone())) && self.text(node).contains("accumulate");
                                self.attributes.insert((env.module, name.clone()), value.filter(|_| !accumulated));
                            }
                            self.declaration(node, operand, &name, env);
                            self.attribute(node, operand, &name, env);
                            if !TYPESPECS.contains(&name.as_str()) {
                                let (args, block) = Self::call_arguments(operand);
                                self.walk_all(&args, env);
                                if let Some(block) = block {
                                    self.walk(block, env, false);
                                }
                            }
                        }
                    }
                    "&" => self.capture(node, operand, env),
                    _ => self.walk(operand, env, false),
                }
            }
            "quote" => {}
            _ => {
                for child in Self::named_children(node) {
                    self.walk(child, env, false);
                }
            }
        }
    }

    fn capture(&mut self, node: Node, operand: Node, env: &Env) {
        // `&f/1`, `&M.f/2`; `&expr` captures an expression, `&1` is a placeholder.
        if operand.kind() == "binary_operator" && self.operator(operand) == "/" {
            let left = field(operand, "left");
            let right = field(operand, "right");
            if let (Some(left), Some(right)) = (left, right) {
                if right.kind() == "integer" {
                    let arity: usize = self.text(right).replace('_', "").parse().unwrap_or(0);
                    // `&>/2` captures the operator as a local function
                    if matches!(left.kind(), "identifier" | "operator_identifier") {
                        let name = self.text(left);
                        self.site(env, node, "capture", Target::Local, name, arity, node);
                        return;
                    }
                    if left.kind() == "call" && Self::child_of_kind(left, "arguments").is_none() {
                        if let Some(dot) = field(left, "target").filter(|t| t.kind() == "dot") {
                            if let (Some(module), Some(name)) = (field(dot, "left"), field(dot, "right")) {
                                if let Some(written) = self.module_text(module, env) {
                                    let name = self.text(name);
                                    let target = Target::Remote { written: written.clone(), expanded: written };
                                    self.site(env, node, "capture", target, name, arity, node);
                                    return;
                                }
                            }
                        }
                    }
                    self.walk(left, env, false);
                    return;
                }
            }
        }
        self.walk(operand, env, false);
    }

    fn call(&mut self, node: Node, env: &Env, pipe: bool) {
        let Some(target) = field(node, "target") else { return };
        let (args, block) = Self::call_arguments(node);
        let arity = args.len() + usize::from(block.is_some()) + usize::from(pipe);
        match target.kind() {
            "identifier" => {
                let name = self.text(target);
                match name.as_str() {
                    "defmodule" | "defprotocol" => return self.defmodule(node, &args, block, env, &name),
                    "defimpl" => return self.defimpl(node, &args, block, env),
                    "quote" => return self.quoted(node, env),
                    "alias" | "import" | "require" | "use" => {
                        self.directive(node, &name, &args, env);
                        // Options may call functions; the module argument is not a site.
                        self.walk_all(args.get(1..).unwrap_or_default(), env);
                        if let Some(block) = block {
                            self.walk(block, env, false);
                        }
                        return;
                    }
                    _ if DEF_KINDS.contains(&name.as_str()) => return self.def(node, &name, &args, block, env),
                    _ => {}
                }
                let excluded = SPECIAL.contains(&name.as_str())
                    || DEFINITIONS.contains(&name.as_str())
                    || WORD_OPERATORS.contains(&name.as_str())
                    || name.starts_with("sigil_");
                // `apply(M, :f, [a, b])` calls M.f/2; `spawn(M, :f, [a])` names it
                if let ("apply" | "spawn" | "spawn_link" | "spawn_monitor", [module, function, list], false) = (name.as_str(), &args[..], pipe) {
                    let written = self.module_text(*module, env).or_else(|| self.held_module(*module, env));
                    if let (Some(written), "atom", "list") = (written, function.kind(), list.kind()) {
                        let f = self.text(*function).trim_start_matches(':').trim_matches('"').to_owned();
                        let target = Target::Remote { written: written.clone(), expanded: written };
                        self.site(env, *function, if name == "apply" { "remote" } else { "capture" }, target, f, Self::named_children(*list).len(), *function);
                    }
                }
                if !excluded {
                    let kind = if pipe { "pipe" } else { "local" };
                    self.site(env, node, kind, Target::Local, name, arity, target);
                }
            }
            "dot" => {
                let left = field(target, "left");
                let right = field(target, "right");
                if let Some(left) = left {
                    self.walk(left, env, false);
                }
                // `map.key` without parentheses is field access; `f.(x)` an anonymous call.
                let no_parens = Self::child_of_kind(node, "arguments").is_none() && block.is_none();
                if let (Some(left), Some(right)) = (left, right) {
                    if matches!(right.kind(), "identifier" | "operator_identifier") && !(no_parens && !pipe) {
                        if let Some(written) = self.module_text(left, env).or_else(|| self.held_module(left, env)) {
                            let name = self.text(right);
                            let kind = if pipe { "pipe" } else { "remote" };
                            let target = Target::Remote { written: written.clone(), expanded: written };
                            self.site(env, node, kind, target, name, arity, right);
                        }
                    }
                }
            }
            _ => self.walk(target, env, false),
        }
        self.walk_all(&args, env);
        if let Some(block) = block {
            self.walk(block, env, false);
        }
    }

    fn defmodule(&mut self, node: Node, args: &[Node], block: Option<Node>, env: &Env, kind: &str) {
        let Some(name_node) = args.first() else { return };
        let written = self.module_text(*name_node, env).unwrap_or_else(|| self.text(*name_node));
        let name = match (self.module_name(env), written.strip_prefix("Elixir.")) {
            (_, Some(absolute)) => absolute.to_string(),
            (Some(parent), None) => format!("{parent}.{written}"),
            (None, None) => written,
        };
        let kind = if kind == "defprotocol" { "defprotocol" } else { "defmodule" };
        let index = self.push_module(name, kind, node, env.module);
        let inner = Env { module: Some(index), caller: None };
        self.walk_all(args.get(1..).unwrap_or_default(), &inner);
        if let Some(block) = block {
            self.walk(block, &inner, false);
        }
    }

    fn defimpl(&mut self, node: Node, args: &[Node], block: Option<Node>, env: &Env) {
        let Some(protocol) = args.first() else { return };
        let protocol = self.module_text(*protocol, env).unwrap_or_else(|| self.text(*protocol));
        let mut for_name = self.module_name(env);
        for arg in args.iter().skip(1).filter(|a| a.kind() == "keywords") {
            for pair in Self::named_children(*arg) {
                let key = field(pair, "key").map(|k| self.text(k)).unwrap_or_default();
                if key.trim().trim_end_matches(':') == "for" {
                    if let Some(value) = field(pair, "value") {
                        for_name = self.module_text(value, env).or_else(|| Some(self.text(value)));
                    }
                }
            }
        }
        let name = format!("{protocol}.{}", for_name.unwrap_or_else(|| "?".into()));
        let index = self.push_module(name, "defimpl", node, env.module);
        let inner = Env { module: Some(index), caller: None };
        self.walk_all(args.get(1..).unwrap_or_default(), &inner);
        if let Some(block) = block {
            self.walk(block, &inner, false);
        }
    }

    fn push_module(&mut self, name: String, kind: &'static str, node: Node, parent: Option<usize>) -> usize {
        self.model.modules.push(Module { name, kind, line_start: Self::line(node), line_end: node.end_position().row + 1, parent });
        self.model.modules.len() - 1
    }

    fn def(&mut self, node: Node, kind: &str, args: &[Node], block: Option<Node>, env: &Env) {
        let Some(head) = args.first() else { return };
        // `name(args) when guard`.
        let (call, guard) = if head.kind() == "binary_operator" && self.operator(*head) == "when" {
            (field(*head, "left"), field(*head, "right"))
        } else {
            (Some(*head), None)
        };
        let Some(call) = call else { return };
        let (name, params) = match call.kind() {
            "identifier" => (Some(self.text(call)), Vec::new()),
            "call" => match field(call, "target") {
                Some(t) if t.kind() == "identifier" => (Some(self.text(t)), Self::call_arguments(call).0),
                _ => (None, Vec::new()),
            },
            _ => (None, Vec::new()),
        };
        let rest: Vec<Node> = args.get(1..).unwrap_or_default().to_vec();
        let Some(name) = name else {
            // `def unquote(name)(...)`: dynamic, not a declaration.
            self.walk_all(&rest, env);
            if let Some(block) = block {
                self.walk(block, env, false);
            }
            return;
        };
        let name_is_using = name == "__using__";
        let arity = params.len();
        let defaults = params.iter().filter(|p| p.kind() == "binary_operator" && self.operator(**p) == "\\\\").count();
        let key = (env.module, name.clone(), arity);
        let line = Self::line(node);
        let end = node.end_position().row + 1;
        let index = match self.index.get(&key) {
            Some(&index) => {
                let f = &mut self.model.functions[index];
                f.clauses += 1;
                f.line_end = f.line_end.max(end);
                f.arity_min = f.arity_min.min(arity - defaults);
                index
            }
            None => {
                let signature = self.text(node).lines().next().unwrap_or("").trim().to_string();
                self.model.functions.push(Function {
                    module: env.module, name, arity, arity_min: arity - defaults, kind: kind.to_string(), clauses: 1,
                    line_start: line, line_end: end, signature, complexity: None,
                });
                let index = self.model.functions.len() - 1;
                self.index.insert(key, index);
                index
            }
        };
        if env.caller.is_none() {
            let (mine, others): (Vec<Annotation>, Vec<Annotation>) = std::mem::take(&mut self.pending).into_iter().partition(|a| a.module == env.module);
            self.pending = others;
            for mut a in mine {
                a.function = Some(index);
                let known = self.model.annotations.iter().any(|b| b.function == a.function && b.name == a.name && b.target == a.target);
                if !known {
                    self.model.annotations.push(a);
                }
            }
        }
        if let Some(body) = block.or_else(|| rest.iter().copied().find(|r| r.kind() == "keywords")) {
            let mut builder = ComplexityBuilder::new();
            complexity(body, &mut builder, self.source);
            let metrics = builder.build();
            let f = &mut self.model.functions[index];
            f.complexity = Some(match f.complexity.take() {
                Some(previous) if previous.cyclomatic_complexity >= metrics.cyclomatic_complexity => previous,
                _ => metrics,
            });
        }
        let inner = Env { module: env.module, caller: Some(index) };
        // the definition around the code read, and what `__using__` returns
        let outer = self.body.replace(node.id());
        if name_is_using && kind == "defmacro" {
            self.using_imports(node, &inner);
        }
        self.walk_all(&params, &inner);
        if let Some(guard) = guard {
            self.walk(guard, &inner, false);
        }
        self.walk_all(&rest, &inner);
        if let Some(block) = block {
            self.walk(block, &inner, false);
        }
        self.body = outer;
    }

    /// the `import`s written directly in the `quote` that is all a `__using__` does.
    fn using_imports(&mut self, node: Node, env: &Env) {
        let Some(quote) = Self::child_of_kind(node, "do_block").map(Self::named_children).filter(|s| s.len() == 1).map(|s| s[0]) else { return };
        if quote.kind() != "call" || field(quote, "target").is_none_or(|t| self.text(t) != "quote") {
            return;
        }
        let Some(body) = Self::child_of_kind(quote, "do_block") else { return };
        let before = self.model.directives.len();
        for statement in Self::named_children(body) {
            if statement.kind() == "call" && field(statement, "target").is_some_and(|t| self.text(t) == "import") {
                self.directive(statement, "import", &Self::call_arguments(statement).0, env);
            }
        }
        self.model.using_imports.extend(self.model.directives.drain(before..));
    }

    /// the module a value holds: `@mod` with `@mod M` before it in the module, `m` with `m = M` its
    /// only binding in the definition.
    fn held_module(&self, node: Node, env: &Env) -> Option<String> {
        if node.kind() == "unary_operator" && self.operator(node) == "@" {
            let name = field(node, "operand").filter(|o| o.kind() == "identifier").map(|o| self.text(o))?;
            return self.attributes.get(&(env.module, name))?.clone();
        }
        if node.kind() != "identifier" {
            return None;
        }
        let name = self.text(node);
        let mut definition = node;
        while Some(definition.id()) != self.body {
            definition = definition.parent()?;
        }
        let mut found = Vec::new();
        self.binders(definition, &name, &mut found);
        match found[..] {
            [Some(value)] if self.text(value) != "__MODULE__" => self.module_text(value, env),
            _ => None,
        }
    }

    /// What binds a name below a node: the value of `name = value`, `None` for a parameter or a pattern.
    fn binders<'n>(&self, node: Node<'n>, name: &str, out: &mut Vec<Option<Node<'n>>>) {
        let mentions = |n: Node| {
            let mut stack = vec![n];
            while let Some(n) = stack.pop() {
                if n.kind() == "identifier" && self.text(n) == name {
                    return true;
                }
                stack.extend(Self::named_children(n));
            }
            false
        };
        if node.kind() == "binary_operator" && matches!(self.operator(node).as_str(), "=" | "<-") {
            if let Some(left) = field(node, "left").filter(|l| mentions(*l)) {
                out.push(field(node, "right").filter(|_| left.kind() == "identifier" && self.operator(node) == "="));
            }
        }
        let head = match node.kind() {
            "stab_clause" => field(node, "left"),
            "call" if field(node, "target").is_some_and(|t| DEF_KINDS.contains(&self.text(t).as_str())) => Self::call_arguments(node).0.first().copied(),
            _ => None,
        };
        if head.is_some_and(mentions) {
            out.push(None);
        }
        for child in Self::named_children(node) {
            self.binders(child, name, out);
        }
    }

    /// the `def`s of a `quote` (outside `unquote`), declared but not read for sites.
    fn quoted(&mut self, node: Node, env: &Env) {
        // the options of this `quote`: `bind_quoted:` values are evaluated by the macro (and
        // disable `unquote`), `unquote: false` disables it.
        let mut unquoting = true;
        let (args, _) = Self::call_arguments(node);
        for keywords in args.iter().filter(|a| a.kind() == "keywords") {
            for pair in Self::named_children(*keywords) {
                let key = field(pair, "key").map(|k| self.text(k)).unwrap_or_default();
                let value = field(pair, "value");
                match key.trim().trim_end_matches(':') {
                    "bind_quoted" => {
                        unquoting = false;
                        if let Some(value) = value {
                            self.walk(value, env, false);
                        }
                    }
                    "unquote" if value.is_some_and(|v| self.text(v) == "false") => unquoting = false,
                    _ => {}
                }
            }
        }
        // (node, nesting): the quotes nested in the quoted body unquote at their own expansion
        let mut stack: Vec<(Node, usize)> = Self::named_children(node).into_iter().rev().map(|n| (n, 0)).collect();
        let mut index: HashMap<(String, usize), usize> = HashMap::new();
        for (i, f) in self.model.quoted.iter().enumerate().filter(|(_, f)| f.module == env.module) {
            index.insert((f.name.clone(), f.arity), i);
        }
        while let Some((current, nesting)) = stack.pop() {
            let mut inner = nesting;
            if current.kind() == "call" {
                let target = field(current, "target").filter(|t| t.kind() == "identifier").map(|t| self.text(t));
                match target.as_deref() {
                    Some("unquote" | "unquote_splicing") => {
                        // evaluated at expansion, in the macro that writes the quote
                        if unquoting && nesting == 0 {
                            let (args, block) = Self::call_arguments(current);
                            self.walk_all(&args, env);
                            if let Some(block) = block {
                                self.walk(block, env, false);
                            }
                        }
                        continue;
                    }
                    Some("quote") => inner = nesting + 1,
                    Some(kind) if DEF_KINDS.contains(&kind) => {
                        if let Some((name, arity, defaults)) = self.def_head(current) {
                            let line = Self::line(current);
                            let end = current.end_position().row + 1;
                            match index.get(&(name.clone(), arity)) {
                                Some(&i) => {
                                    let f = &mut self.model.quoted[i];
                                    f.clauses += 1;
                                    f.line_end = f.line_end.max(end);
                                    f.arity_min = f.arity_min.min(arity - defaults);
                                }
                                None => {
                                    let signature = self.text(current).lines().next().unwrap_or("").trim().to_string();
                                    self.model.quoted.push(Function {
                                        module: env.module, name: name.clone(), arity, arity_min: arity - defaults, kind: kind.to_string(),
                                        clauses: 1, line_start: line, line_end: end, signature, complexity: None,
                                    });
                                    index.insert((name, arity), self.model.quoted.len() - 1);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            // Reversed: source order, the first clause of a name declares it.
            stack.extend(Self::named_children(current).into_iter().rev().map(|n| (n, inner)));
        }
    }

    /// (name, arity, default arguments) of `def name(args) [when guard]`; `None` when the name is dynamic.
    fn def_head(&self, node: Node) -> Option<(String, usize, usize)> {
        let (args, _) = Self::call_arguments(node);
        let head = args.first()?;
        let call = if head.kind() == "binary_operator" && self.operator(*head) == "when" { field(*head, "left")? } else { *head };
        let (name, params) = match call.kind() {
            "identifier" => (self.text(call), Vec::new()),
            "call" => match field(call, "target") {
                Some(t) if t.kind() == "identifier" => (self.text(t), Self::call_arguments(call).0),
                _ => return None,
            },
            _ => return None,
        };
        if name == "unquote" {
            return None;
        }
        let defaults = params.iter().filter(|p| p.kind() == "binary_operator" && self.operator(**p) == "\\\\").count();
        Some((name, params.len(), defaults))
    }

    fn directive(&mut self, node: Node, kind: &str, args: &[Node], env: &Env) {
        let Some(first) = args.first() else { return };
        let kind: &'static str = match kind {
            "alias" => "alias",
            "import" => "import",
            "require" => "require",
            _ => "use",
        };
        let mut options: HashMap<String, Node> = HashMap::new();
        for arg in args.iter().skip(1).filter(|a| a.kind() == "keywords") {
            for pair in Self::named_children(*arg) {
                let key = field(pair, "key").map(|k| self.text(k)).unwrap_or_default();
                if let Some(value) = field(pair, "value") {
                    options.insert(key.trim().trim_end_matches(':').to_string(), value);
                }
            }
        }
        // `alias A.{B, C}`: one directive per module.
        let mut targets: Vec<String> = Vec::new();
        if first.kind() == "dot" && field(*first, "right").is_some_and(|r| r.kind() == "tuple") {
            if let (Some(base), Some(tuple)) = (field(*first, "left"), field(*first, "right")) {
                if let Some(base) = self.module_text(base, env) {
                    for item in Self::named_children(tuple) {
                        if item.kind() == "alias" {
                            targets.push(format!("{base}.{}", self.text(item)));
                        }
                    }
                }
            }
        } else if let Some(target) = self.module_text(*first, env) {
            targets.push(target);
        }
        let pairs = |walker: &Self, node: Option<&Node>| -> Option<Vec<(String, usize)>> {
            let list = node?;
            let mut out = Vec::new();
            for keywords in Self::named_children(*list) {
                for pair in Self::named_children(keywords) {
                    let key = field(pair, "key").map(|k| walker.text(k)).unwrap_or_default();
                    let value = field(pair, "value").map(|v| walker.text(v)).unwrap_or_default();
                    out.push((key.trim().trim_end_matches(':').to_string(), value.parse().unwrap_or(usize::MAX)));
                }
            }
            Some(out)
        };
        let only = options.get("only").filter(|n| n.kind() == "list").and_then(|n| pairs(self, Some(n)));
        // `only: :functions` / `:macros` keep every function of that kind: treated as no list.
        let except = pairs(self, options.get("except").filter(|n| n.kind() == "list")).unwrap_or_default();
        let as_name = options.get("as").map(|v| self.text(*v));
        let opaque_only = options.get("only").is_some_and(|n| n.kind() != "list");
        for target in targets {
            let alias = match kind {
                "alias" => Some(as_name.clone().unwrap_or_else(|| target.rsplit('.').next().unwrap_or("").to_string())),
                _ => as_name.clone(),
            };
            self.model.directives.push(Directive {
                module: env.module,
                function: env.caller,
                kind,
                target,
                alias,
                only: if opaque_only { Some(Vec::new()) } else { only.clone() },
                except: except.clone(),
                line: Self::line(node),
            });
        }
    }

    /// module attributes that annotate the module or the next definition (module level only).
    fn attribute(&mut self, node: Node, operand: Node, name: &str, env: &Env) {
        if env.caller.is_some() || env.module.is_none() {
            return;
        }
        let module_level = MODULE_ATTRIBUTES.contains(&name);
        if !module_level && !FUNCTION_ATTRIBUTES.contains(&name) {
            return;
        }
        let args = Self::call_arguments(operand).0;
        // the modules named: an alias, a list of aliases, `{Alias, opts}` (`@derive`)
        let mut targets = Vec::new();
        if matches!(name, "behaviour" | "behavior" | "derive" | "impl") {
            let mut items: Vec<Node> = args.clone();
            if let [one] = args.as_slice() {
                if one.kind() == "list" {
                    items = Self::named_children(*one);
                }
            }
            for item in items {
                let item = if item.kind() == "tuple" { Self::named_children(item).first().copied().unwrap_or(item) } else { item };
                if item.kind() == "alias" || item.kind() == "dot" {
                    if let Some(t) = self.module_text(item, env) {
                        targets.push(Some(t));
                    }
                }
            }
        }
        if targets.is_empty() {
            targets.push(None);
        }
        let name = if name == "behavior" { "behaviour" } else { name };
        for target in targets {
            let a = Annotation { module: env.module, function: None, name: format!("@{name}"), target, line: Self::line(node) };
            if module_level {
                self.model.annotations.push(a);
            } else {
                self.pending.push(a);
            }
        }
    }

    /// `@type t(a) :: …`, `@typep`, `@opaque`, `@callback f(a) :: r [when …]`, `@macrocallback`.
    fn declaration(&mut self, node: Node, operand: Node, attribute: &str, env: &Env) {
        let kind: &'static str = match attribute {
            "type" => "type",
            "typep" => "typep",
            "opaque" => "opaque",
            "callback" => "callback",
            "macrocallback" => "macrocallback",
            _ => return,
        };
        let Some(mut spec) = Self::call_arguments(operand).0.first().copied() else { return };
        // `head :: type when guards`
        if spec.kind() == "binary_operator" && self.operator(spec) == "when" {
            let Some(left) = field(spec, "left") else { return };
            spec = left;
        }
        if spec.kind() != "binary_operator" || self.operator(spec) != "::" {
            return;
        }
        let Some(head) = field(spec, "left") else { return };
        let (name, arity) = match head.kind() {
            "identifier" => (self.text(head), 0),
            "call" => match field(head, "target") {
                Some(t) if t.kind() == "identifier" => (self.text(t), Self::call_arguments(head).0.len()),
                _ => return,
            },
            _ => return,
        };
        let signature = self.text(node).lines().next().unwrap_or("").trim().to_string();
        self.model.declarations.push(Declaration {
            module: env.module,
            kind,
            name,
            arity,
            line_start: Self::line(node),
            line_end: node.end_position().row + 1,
            signature,
        });
    }

    fn site(&mut self, env: &Env, node: Node, kind: &'static str, target: Target, name: String, arity: usize, at: Node) {
        self.model.sites.push(Site {
            module: env.module,
            caller: env.caller,
            name,
            arity,
            kind,
            target,
            line: Self::line(at),
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
            resolution: Err("unresolved"),
        });
    }
}

/// Cyclomatic complexity of a function body (branches of case/cond/if/with/receive, `fn`
/// clauses, boolean operators, rescue/catch).
fn complexity(node: Node, builder: &mut ComplexityBuilder, source: &[u8]) {
    match node.kind() {
        "stab_clause" => builder.add_branch(),
        "rescue_block" | "catch_block" => builder.add_exception_handler(),
        "binary_operator" => {
            let mut cursor = node.walk();
            let operator = node.children(&mut cursor).find(|c| !c.is_named()).and_then(|o| o.utf8_text(source).ok()).unwrap_or("");
            if matches!(operator, "and" | "or" | "&&" | "||") {
                builder.add_logical_operator();
            }
        }
        "call" => {
            let name = field(node, "target").and_then(|t| t.utf8_text(source).ok()).unwrap_or("");
            match name {
                "if" | "unless" => builder.add_branch(),
                "for" => builder.add_loop(),
                _ => {}
            }
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        complexity(child, builder, source);
    }
}

/// Aliases in scope at a site: module-level and enclosing-function directives declared on
/// an earlier line (Elixir aliases are lexical, from the declaration on).
fn expand(model: &Model, site: &Site, written: &str) -> String {
    expand_at(model, site.module, site.caller, site.line, written)
}

/// `written` with the aliases in scope at `line` of `module` (inside function `caller`) expanded.
fn expand_at(model: &Model, module: Option<usize>, caller: Option<usize>, line: usize, written: &str) -> String {
    let (head, rest) = written.split_once('.').map_or((written, None), |(h, r)| (h, Some(r)));
    let mut chain = Vec::new();
    let mut current = module;
    while let Some(m) = current {
        chain.push(m);
        current = model.modules[m].parent;
    }
    // Nearest scope first: the function, then the module and its parents.
    let scoped = model.directives.iter().filter(|d| d.kind == "alias" && d.line < line).filter(|d| match d.function {
        Some(f) => caller == Some(f),
        None => d.module.is_none_or(|m| chain.contains(&m)),
    });
    let mut best: Option<&Directive> = None;
    for d in scoped {
        if d.alias.as_deref() == Some(head) && best.is_none_or(|b| d.line > b.line) {
            best = Some(d);
        }
    }
    // Nested modules alias their short name inside the parent (`defmodule Inner` → `Inner`).
    let nested = chain.iter().find_map(|m| {
        model.modules.iter().find(|n| n.parent == Some(*m) && n.name.rsplit('.').next() == Some(head) && n.line_start < line)
    });
    let base = match (best, nested) {
        (Some(d), _) => d.target.clone(),
        (None, Some(n)) => n.name.clone(),
        (None, None) => return written.to_string(),
    };
    match rest {
        Some(rest) => format!("{base}.{rest}"),
        None => base,
    }
}

fn resolve(model: &mut Model) {
    // the modules named by attributes, aliases expanded at the attribute's line
    let targets: Vec<Option<String>> = model
        .annotations
        .iter()
        .map(|a| a.target.as_ref().map(|t| if t.starts_with(':') { t.clone() } else { expand_at(model, a.module, None, a.line, t) }))
        .collect();
    for (a, t) in model.annotations.iter_mut().zip(targets) {
        a.target = t;
    }
    // `alias A.B` then `import B`, `use B`
    let named: Vec<String> = model.directives.iter()
        .map(|d| if d.kind == "alias" || d.target.starts_with(':') { d.target.clone() } else { expand_at(model, d.module, d.function, d.line, &d.target) })
        .collect();
    for (d, name) in model.directives.iter_mut().zip(named) {
        d.target = name;
    }
    let named: Vec<String> = model.using_imports.iter().map(|d| expand_at(model, d.module, d.function, d.line, &d.target)).collect();
    for (d, name) in model.using_imports.iter_mut().zip(named) {
        d.target = name;
    }
    let expanded: Vec<Option<String>> = model
        .sites
        .iter()
        .map(|s| match &s.target {
            Target::Remote { written, .. } if !written.starts_with(':') => Some(expand(model, s, written)),
            _ => None,
        })
        .collect();
    for (site, name) in model.sites.iter_mut().zip(expanded) {
        if let (Target::Remote { expanded, .. }, Some(name)) = (&mut site.target, name) {
            *expanded = name;
        }
    }
    let module_index: HashMap<&str, Vec<usize>> = model.modules.iter().enumerate().fold(HashMap::new(), |mut m, (i, md)| {
        m.entry(md.name.as_str()).or_default().push(i);
        m
    });
    let resolutions: Vec<Result<usize, &'static str>> = model
        .sites
        .iter()
        .map(|site| match &site.target {
            Target::Local => {
                let local: Vec<usize> = (0..model.functions.len())
                    .filter(|&i| model.functions[i].module == site.module && model.functions[i].name == site.name && model.functions[i].accepts(site.arity))
                    .collect();
                match local.as_slice() {
                    [one] => Ok(*one),
                    [] => Err("imported_or_kernel"),
                    _ => Err("ambiguous"),
                }
            }
            Target::Remote { expanded, .. } => match module_index.get(expanded.as_str()).map(Vec::as_slice) {
                Some([module]) => {
                    let found: Vec<usize> = (0..model.functions.len())
                        .filter(|&i| {
                            let f = &model.functions[i];
                            f.module == Some(*module) && f.name == site.name && f.accepts(site.arity)
                        })
                        .collect();
                    match found.as_slice() {
                        [one] if model.functions[*one].is_public() || site.module == Some(*module) => Ok(*one),
                        [_] => Err("private_function"),
                        [] => Err("not_in_module"),
                        _ => Err("ambiguous"),
                    }
                }
                Some(_) => Err("ambiguous_module"),
                None => Err("other_file"),
            },
        })
        .collect();
    for (site, resolution) in model.sites.iter_mut().zip(resolutions) {
        site.resolution = resolution;
    }
}

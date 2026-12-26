// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the imports, contracts,
//! functions and call sites of one Solidity file, with the local names that shadow a name.
//!
//! tree-sitter-solidity gives member access and indexing no static
//! precedence, so `a + b.f()` parses as `(a + b).f()`. In valid Solidity a binary operand
//! is an object of `.`/`[` only inside parentheses (a `parenthesized_expression` node): an
//! unparenthesized `binary_expression` there is that defect, and its rightmost operand is
//! the real object.

use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Debug, Clone, Serialize)]
pub struct Import {
    pub path: String,
    /// `import "p"`: every top-level symbol; otherwise the listed ones
    pub all: bool,
    /// (name in this file, name in the imported file)
    pub symbols: Vec<(String, String)>,
    /// `import "p" as N` / `import * as N from "p"`
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Contract {
    pub name: String,
    /// contract | interface | library
    pub kind: &'static str,
    pub is_abstract: bool,
    /// The bases as written (`B`, `N.B`).
    pub bases: Vec<String>,
    /// Members that are not functions or modifiers (state variables, structs, enums,
    /// events, errors, user-defined value types): a call of such a name is not a call of a
    /// function.
    pub members: Vec<String>,
    pub line_start: usize,
    pub line_end: usize,
    /// the `using … for …` directives of the contract.
    pub usings: Vec<Using>,
    /// the declared types of the state variables that a contract derived from this one sees
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub state_types: Vec<(String, String)>,
}

/// `using L for T;`, `using {f, L.g} for T [global];`, `using L for *;`.
#[derive(Debug, Clone, Serialize)]
pub struct Using {
    /// The library path (`L`, `N.L`) of `using L for …`.
    pub library: Option<String>,
    /// The function paths of `using {f, L.g as +} for …` (operator aliases dropped).
    pub functions: Vec<String>,
    /// The type as `canonical_type` writes it, or `*`.
    pub for_type: String,
    pub global: bool,
}

/// a struct, enum, event, error or user-defined value type (searchable, never a call target).
#[derive(Debug, Clone, Serialize)]
pub struct TypeDecl {
    pub name: String,
    /// struct | enum | event | error | type
    pub kind: &'static str,
    pub contract: Option<usize>,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Function {
    pub name: String,
    pub contract: Option<usize>,
    /// function | modifier | constructor | fallback | receive
    pub kind: &'static str,
    pub visibility: &'static str,
    pub is_virtual: bool,
    pub params: usize,
    /// Parameter types as written, without spaces and with `uint`/`int`/`byte` spelled as
    /// their canonical types: two functions with the same list are an override, not an
    /// overload.
    pub param_types: Vec<String>,
    pub has_body: bool,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    pub parameters: Vec<String>,
    /// the declared return types (canonical).
    pub returns: Vec<String>,
    #[serde(skip)]
    pub complexity: Option<ComplexityMetrics>,
}

/// a struct of the file or of a contract with its fields' declared types (canonical).
#[derive(Debug, Clone, Serialize)]
pub struct StructDef {
    pub name: String,
    pub contract: Option<usize>,
    pub fields: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Site {
    pub name: String,
    /// `X` of `X.f(…)` when X is a path of names (`L`, `N.L`, `super`, `this`).
    pub qualifier: Option<String>,
    /// call | member (`expr.f(…)` on a computed value) | new | modifier
    pub kind: &'static str,
    pub args: usize,
    pub local: bool,
    pub contract: Option<usize>,
    pub line: usize,
    pub col: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub caller: Option<usize>,
    /// the declared type (canonical) of a plain-name qualifier (parameter, local, state variable).
    pub receiver_type: Option<String>,
    /// the receiver written as steps (`{"name","type"}`, `{"index"}`, `{"field"}`, `{"call",
    /// "qualifier","args"}` of a static callee, `{"method","args"}` on a value), when it is more than a plain name.
    pub receiver_chain: Option<Vec<serde_json::Value>>,
    /// the type of each argument, empty when the source does not write it (`int`: a number)
    pub arg_types: Vec<String>,
    /// the function is named as an argument, not called
    pub value: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Model {
    pub imports: Vec<Import>,
    pub contracts: Vec<Contract>,
    pub functions: Vec<Function>,
    /// Top-level names that are not functions or contracts (structs, enums, events, errors,
    /// constants, user-defined value types).
    pub other_names: Vec<String>,
    /// file-level `using` directives.
    pub usings: Vec<Using>,
    pub structs: Vec<StructDef>,
    #[serde(skip)]
    pub types: Vec<TypeDecl>,
    #[serde(skip)]
    pub sites: Vec<Site>,
}

/// the kind of a type-like declaration node.
fn type_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "struct_declaration" => Some("struct"),
        "enum_declaration" => Some("enum"),
        "event_definition" => Some("event"),
        "error_declaration" => Some("error"),
        "user_defined_type_definition" => Some("type"),
        _ => None,
    }
}

/// a `using` directive read from its text (`using A for B [global];`).
fn using_directive(text: &str) -> Option<Using> {
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let rest = compact.strip_prefix("using ")?.trim_end_matches(';').trim();
    let (global, rest) = match rest.strip_suffix(" global") {
        Some(r) => (true, r.trim()),
        None => (false, rest),
    };
    let (attached, ty) = rest.rsplit_once(" for ")?;
    let attached = attached.trim();
    let ty = ty.trim();
    let for_type = if ty == "*" { "*".to_owned() } else { canonical_type(ty) };
    if let Some(list) = attached.strip_prefix('{').and_then(|a| a.strip_suffix('}')) {
        let functions = list
            .split(',')
            .filter_map(|f| f.split(" as ").next().map(|f| f.trim().to_owned()))
            .filter(|f| !f.is_empty())
            .collect();
        return Some(Using { library: None, functions, for_type, global });
    }
    Some(Using { library: Some(attached.to_owned()), functions: Vec::new(), for_type, global })
}

fn named(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|n| n.kind() != "comment").collect()
}

fn line(node: Node) -> usize {
    node.start_position().row + 1
}

fn end_line(node: Node) -> usize {
    let end = node.end_position();
    if end.column == 0 && end.row > node.start_position().row { end.row } else { end.row + 1 }
}

/// The expression inside the `expression` wrapper nodes.
fn unwrap(node: Node) -> Node {
    let mut n = node;
    while n.kind() == "expression" {
        match named(n).into_iter().next() {
            Some(c) => n = c,
            None => break,
        }
    }
    n
}

struct Builder<'s> {
    source: &'s [u8],
    model: Model,
    contract: Option<usize>,
    caller: Option<usize>,
    locals: Vec<HashSet<String>>,
    /// declared types of the locals (same scopes as `locals`) and of the contract's state variables.
    local_types: Vec<HashMap<String, String>>,
    state_types: HashMap<String, String>,
}

pub fn analyze(root: Node, source: &[u8]) -> Model {
    let mut b = Builder {
        source,
        model: Model::default(),
        contract: None,
        caller: None,
        locals: Vec::new(),
        local_types: Vec::new(),
        state_types: HashMap::new(),
    };
    for child in named(root) {
        b.top(child);
    }
    b.model
}

impl<'s> Builder<'s> {
    fn text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_owned()
    }

    fn top(&mut self, node: Node) {
        match node.kind() {
            "import_directive" => self.import(node),
            "contract_declaration" | "interface_declaration" | "library_declaration" => self.contract(node),
            "function_definition" => self.function(node, "function"),
            "struct_declaration" | "enum_declaration" | "event_definition" | "error_declaration" | "constant_variable_declaration"
            | "user_defined_type_definition" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let t = self.text(n);
                    self.model.other_names.push(t);
                }
                self.type_decl(node, None);
                self.struct_def(node, None);
                self.walk(node);
            }
            "using_directive" => {
                if let Some(u) = using_directive(&self.text(node)) {
                    self.model.usings.push(u);
                }
            }
            _ => self.walk(node),
        }
    }

    /// a struct, enum, event, error or value type of the file or of a contract.
    fn type_decl(&mut self, node: Node, contract: Option<usize>) {
        let (Some(kind), Some(name)) = (type_kind(node.kind()), node.child_by_field_name("name")) else { return };
        let name = self.text(name);
        self.model.types.push(TypeDecl { name, kind, contract, line_start: line(node), line_end: end_line(node) });
    }

    /// the fields of a struct declaration.
    fn struct_def(&mut self, node: Node, contract: Option<usize>) {
        if node.kind() != "struct_declaration" {
            return;
        }
        let Some(name) = node.child_by_field_name("name") else { return };
        let mut fields = Vec::new();
        let mut stack = named(node);
        while let Some(c) = stack.pop() {
            if c.kind() == "struct_member" {
                if let (Some(n), Some(t)) = (c.child_by_field_name("name"), c.child_by_field_name("type")) {
                    fields.push((self.text(n), canonical_type(&self.text(t))));
                }
            } else if c.kind() == "struct_body" {
                stack.extend(named(c));
            }
        }
        fields.reverse();
        let name = self.text(name);
        self.model.structs.push(StructDef { name, contract, fields });
    }

    fn import(&mut self, node: Node) {
        let path = node.child_by_field_name("source").map(|s| self.text(s).trim_matches(|c| c == '"' || c == '\'').to_owned()).unwrap_or_default();
        let text = self.text(node);
        let mut symbols = Vec::new();
        let mut namespace = None;
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        let mut i = 0;
        while i < children.len() {
            let c = children[i];
            match node.field_name_for_child(i as u32) {
                Some("import_name") => {
                    let name = self.text(c);
                    let alias = (i + 2 < children.len() && node.field_name_for_child((i + 2) as u32) == Some("alias") && self.text(children[i + 1]) == "as")
                        .then(|| self.text(children[i + 2]));
                    if alias.is_some() {
                        i += 2;
                    }
                    symbols.push((alias.unwrap_or_else(|| name.clone()), name));
                }
                Some("alias") => namespace = Some(self.text(c)),
                _ => {}
            }
            i += 1;
        }
        let all = symbols.is_empty() && namespace.is_none() && !text.contains('{');
        self.model.imports.push(Import { path, all, symbols, namespace });
    }

    fn contract(&mut self, node: Node) {
        let kind = match node.kind() {
            "interface_declaration" => "interface",
            "library_declaration" => "library",
            _ => "contract",
        };
        let name = node.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default();
        let bases: Vec<String> = named(node)
            .into_iter()
            .filter(|c| c.kind() == "inheritance_specifier")
            .filter_map(|c| c.child_by_field_name("ancestor").map(|a| self.text(a)))
            .collect();
        let is_abstract = self.text(node).trim_start().starts_with("abstract");
        let mut members = Vec::new();
        let mut usings = Vec::new();
        let mut state_types = HashMap::new();
        let mut type_nodes = Vec::new();
        let mut visible = Vec::new();
        if let Some(body) = node.child_by_field_name("body") {
            for member in named(body) {
                if member.kind() == "using_directive" {
                    usings.extend(using_directive(&self.text(member)));
                    continue;
                }
                if matches!(member.kind(), "function_definition" | "modifier_definition" | "constructor_definition" | "fallback_receive_definition") {
                    continue;
                }
                if let Some(n) = member.child_by_field_name("name") {
                    members.push(self.text(n));
                    if member.kind() == "state_variable_declaration" {
                        if let Some(t) = member.child_by_field_name("type") {
                            let ty = canonical_type(&self.text(t));
                            if !self.text(member).split(|c: char| !c.is_alphanumeric()).any(|w| w == "private") {
                                visible.push((self.text(n), ty.clone()));
                            }
                            state_types.insert(self.text(n), ty);
                        }
                    }
                }
                if type_kind(member.kind()).is_some() {
                    type_nodes.push(member);
                }
            }
        }
        self.model.contracts.push(Contract { name, kind, is_abstract, bases, members, line_start: line(node), line_end: end_line(node), usings, state_types: visible });
        let index = self.model.contracts.len() - 1;
        for member in type_nodes {
            self.type_decl(member, Some(index));
            self.struct_def(member, Some(index));
        }
        let saved_state = std::mem::replace(&mut self.state_types, state_types);
        // base constructor arguments in the inheritance list are evaluated outside any function
        for spec in named(node).into_iter().filter(|c| c.kind() == "inheritance_specifier") {
            for arg in named(spec).into_iter().filter(|a| a.kind() == "call_argument") {
                self.walk(arg);
            }
        }
        let saved = self.contract.replace(index);
        if let Some(body) = node.child_by_field_name("body") {
            for member in named(body) {
                match member.kind() {
                    "function_definition" => self.function(member, "function"),
                    "modifier_definition" => self.function(member, "modifier"),
                    "constructor_definition" => self.function(member, "constructor"),
                    "fallback_receive_definition" => {
                        let kind = if self.text(member).trim_start().starts_with("receive") { "receive" } else { "fallback" };
                        self.function(member, kind);
                    }
                    _ => self.walk(member),
                }
            }
        }
        self.contract = saved;
        self.state_types = saved_state;
    }

    fn function(&mut self, node: Node, kind: &'static str) {
        let name = match kind {
            "function" | "modifier" => node.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default(),
            other => other.to_owned(),
        };
        let params: Vec<Node> = named(node).into_iter().filter(|c| c.kind() == "parameter").collect();
        let names: Vec<String> = params.iter().filter_map(|p| p.child_by_field_name("name").map(|n| self.text(n))).collect();
        let param_types: Vec<String> = params.iter().map(|p| p.child_by_field_name("type").map(|t| canonical_type(&self.text(t))).unwrap_or_default()).collect();
        let visibility = named(node)
            .into_iter()
            .find(|c| c.kind() == "visibility")
            .map(|v| match self.text(v).as_str() {
                "private" => "private",
                "internal" => "internal",
                "external" => "external",
                _ => "public",
            })
            // free functions are internal; members default to public (modifiers internal)
            .unwrap_or(if self.contract.is_none() || kind == "modifier" { "internal" } else { "public" });
        let is_virtual = named(node).iter().any(|c| c.kind() == "virtual");
        let body = node.child_by_field_name("body");
        let header_end = body.map(|b| b.start_byte()).unwrap_or(node.end_byte());
        let signature = String::from_utf8_lossy(&self.source[node.start_byte()..header_end]).split_whitespace().collect::<Vec<_>>().join(" ");
        self.model.functions.push(Function {
            name,
            contract: self.contract,
            kind,
            visibility,
            is_virtual,
            params: params.len(),
            param_types,
            has_body: body.is_some(),
            line_start: line(node),
            line_end: end_line(node),
            signature,
            parameters: names.clone(),
            returns: node
                .child_by_field_name("return_type")
                .map(|r| named(r).into_iter().filter(|p| p.kind() == "parameter").map(|p| p.child_by_field_name("type").map(|t| canonical_type(&self.text(t))).unwrap_or_default()).collect())
                .unwrap_or_default(),
            complexity: body.map(|b| complexity(b, self.source)),
        });
        let index = self.model.functions.len() - 1;
        let saved = self.caller.replace(index);
        // parameters (and named returns) are locals of the body and of the modifiers
        let mut locals: HashSet<String> = names.iter().cloned().collect();
        let mut types: HashMap<String, String> = params
            .iter()
            .filter_map(|p| Some((self.text(p.child_by_field_name("name")?), canonical_type(&self.text(p.child_by_field_name("type")?)))))
            .collect();
        if let Some(r) = node.child_by_field_name("return_type") {
            for p in named(r) {
                if let Some(n) = p.child_by_field_name("name") {
                    locals.insert(self.text(n));
                    if let Some(t) = p.child_by_field_name("type") {
                        types.insert(self.text(n), canonical_type(&self.text(t)));
                    }
                }
            }
        }
        self.locals.push(locals);
        self.local_types.push(types);
        for m in named(node).into_iter().filter(|c| c.kind() == "modifier_invocation") {
            self.modifier(m);
        }
        if let Some(b) = body {
            self.block(b);
        }
        self.locals.pop();
        self.local_types.pop();
        self.caller = saved;
    }

    /// A body or block: its variable declarations are locals of the whole block (a
    /// conservative superset of Solidity's scoping).
    fn block(&mut self, node: Node) {
        let mut locals = HashSet::new();
        self.collect_locals(node, &mut locals);
        self.locals.push(locals);
        let mut types = HashMap::new();
        self.collect_local_types(node, &mut types);
        self.local_types.push(types);
        self.walk(node);
        self.locals.pop();
        self.local_types.pop();
    }

    /// the declared types of the variables of a block (two declarations with different types: unknown).
    fn collect_local_types(&self, node: Node, out: &mut HashMap<String, String>) {
        for c in named(node) {
            if c.kind() == "variable_declaration" {
                if let (Some(n), Some(t)) = (c.child_by_field_name("name"), c.child_by_field_name("type")) {
                    let ty = canonical_type(&self.text(t));
                    let entry = out.entry(self.text(n)).or_insert_with(|| ty.clone());
                    if *entry != ty {
                        entry.clear();
                    }
                }
            }
            if !matches!(c.kind(), "function_definition") {
                self.collect_local_types(c, out);
            }
        }
    }

    /// the declared type of a plain name in scope (innermost first, then the state variables).
    fn declared_type(&self, name: &str) -> Option<String> {
        for (names, types) in self.locals.iter().zip(self.local_types.iter()).rev() {
            if names.contains(name) {
                return types.get(name).filter(|t| !t.is_empty()).cloned();
            }
        }
        self.state_types.get(name).filter(|t| !t.is_empty()).cloned()
    }

    fn collect_locals(&self, node: Node, out: &mut HashSet<String>) {
        for c in named(node) {
            // `parameter` inside a body: try/catch returns and catch clauses
            if matches!(c.kind(), "variable_declaration" | "yul_variable_declaration" | "parameter") {
                if let Some(n) = c.child_by_field_name("name").or_else(|| c.child_by_field_name("left")) {
                    out.insert(self.text(n));
                }
            }
            if c.kind() == "variable_declaration_tuple" {
                for v in named(c) {
                    if let Some(n) = v.child_by_field_name("name") {
                        out.insert(self.text(n));
                    }
                }
            }
            if !matches!(c.kind(), "function_definition") {
                self.collect_locals(c, out);
            }
        }
    }

    /// a name in a contract with bases that the file gives no other meaning: maybe a state variable
    /// of a base.
    fn inherited_name(&self, name: &str) -> bool {
        self.contract.is_some_and(|c| !self.model.contracts[c].bases.is_empty()) && !matches!(name, "super" | "this" | "msg" | "tx" | "block" | "abi" | "type")
            && !self.model.imports.iter().any(|i| i.namespace.as_deref() == Some(name) || i.symbols.iter().any(|(n, _)| n == name))
            && name.starts_with(|c: char| c.is_lowercase() || c == '_')
    }

    fn is_local(&self, name: &str) -> bool {
        self.locals.iter().any(|l| l.contains(name))
    }

    fn modifier(&mut self, node: Node) {
        let children = named(node);
        let Some(target) = children.iter().find(|c| matches!(c.kind(), "identifier" | "member_expression" | "user_defined_type")).copied() else { return };
        let text = self.text(target);
        let args = count_args(&children);
        let (qualifier, name) = match text.rsplit_once('.') {
            Some((q, n)) => (Some(q.to_owned()), n.to_owned()),
            None => (None, text.clone()),
        };
        let at = if target.kind() == "member_expression" { target.child_by_field_name("property").unwrap_or(target) } else { target };
        self.site(name, qualifier, "modifier", args, at);
        for arg in children.into_iter().filter(|c| c.kind() == "call_argument") {
            self.walk(arg);
        }
    }

    /// the steps of a receiver expression (None: not a chain of names, indexing, fields and calls).
    fn receiver_chain(&self, node: Node, depth: usize) -> Option<Vec<serde_json::Value>> {
        if depth > 8 {
            return None;
        }
        let n = self.real_object(node);
        match n.kind() {
            "identifier" => {
                let name = self.text(n);
                Some(vec![serde_json::json!({"name": name, "type": self.declared_type(&name)})])
            }
            "member_expression" => {
                let mut chain = self.receiver_chain(n.child_by_field_name("object")?, depth + 1)?;
                chain.push(serde_json::json!({"field": self.text(n.child_by_field_name("property")?)}));
                Some(chain)
            }
            "array_access" => {
                let mut chain = self.receiver_chain(n.child_by_field_name("base")?, depth + 1)?;
                chain.push(serde_json::json!({"index": true}));
                Some(chain)
            }
            "call_expression" => {
                let args = count_args(&named(n));
                let f = unwrap(n.child_by_field_name("function")?);
                match f.kind() {
                    "identifier" => Some(vec![serde_json::json!({"call": self.text(f), "args": args})]),
                    "member_expression" => {
                        let object = self.real_object(f.child_by_field_name("object")?);
                        let method = self.text(f.child_by_field_name("property")?);
                        // a static callee `L.f` / `N.C.f` (the first name is not a value in scope)
                        if let Some(q) = self.path(object) {
                            let first = q.split('.').next().unwrap_or("");
                            if !self.is_local(first) && !self.state_types.contains_key(first) {
                                return Some(vec![serde_json::json!({"call": method, "qualifier": q, "args": args})]);
                            }
                        }
                        let mut chain = self.receiver_chain(object, depth + 1)?;
                        chain.push(serde_json::json!({"method": method, "args": args}));
                        Some(chain)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn site(&mut self, name: String, qualifier: Option<String>, kind: &'static str, args: usize, at: Node) {
        let first = qualifier.as_deref().map(|q| q.split('.').next().unwrap_or("")).unwrap_or(&name).to_owned();
        let local = !matches!(first.as_str(), "super" | "this") && self.is_local(&first);
        let receiver_type = qualifier.as_deref().filter(|q| !q.contains('.') && kind == "call").and_then(|q| self.declared_type(q));
        let p = at.start_position();
        self.model.sites.push(Site {
            name,
            qualifier,
            kind,
            args,
            local,
            contract: self.contract,
            line: p.row + 1,
            col: p.column,
            start_byte: at.start_byte(),
            end_byte: at.end_byte(),
            caller: self.caller,
            receiver_type,
            receiver_chain: None,
            arg_types: Vec::new(),
            value: false,
        });
    }

    /// what the source says of the types of the arguments of the call just recorded.
    fn site_arg_types(&mut self, call: Node) {
        let mut types = Vec::new();
        for argument in named(call).into_iter().filter(|c| c.kind() == "call_argument") {
            let Some(value) = named(argument).into_iter().next().filter(|v| v.kind() != "call_struct_argument") else {
                types.clear();
                break;
            };
            types.push(self.arg_type(unwrap(value)).unwrap_or_default());
        }
        if let Some(site) = self.model.sites.last_mut() {
            site.arg_types = types;
        }
    }

    fn arg_type(&self, node: Node) -> Option<String> {
        let text = self.text(node);
        match node.kind() {
            "number_literal" if !text.starts_with("0x") => Some("int".into()),
            "string_literal" => Some("string".into()),
            "boolean_literal" | "true" | "false" => Some("bool".into()),
            "identifier" => self.declared_type(&text),
            "member_expression" => match text.as_str() {
                "msg.sender" | "tx.origin" | "block.coinbase" => Some("address".into()),
                "msg.value" | "block.timestamp" | "block.number" => Some("uint256".into()),
                _ => None,
            },
            // `address(x)`, `uint8(x)`
            _ => {
                let cast = text.split('(').next().filter(|_| text.ends_with(')')).unwrap_or("").trim();
                let elementary = cast == "address" || cast == "string" || ["uint", "int", "bytes"].iter().any(|b| cast.strip_prefix(b).is_some_and(|r| r.chars().all(|c| c.is_ascii_digit())));
                elementary.then(|| canonical_type(cast))
            }
        }
    }

    /// A path of names (`a`, `a.b`), else None.
    fn path(&self, node: Node) -> Option<String> {
        let n = unwrap(node);
        match n.kind() {
            "identifier" => Some(self.text(n)),
            "member_expression" => {
                let object = self.real_object(n.child_by_field_name("object")?);
                Some(format!("{}.{}", self.path(object)?, self.text(n.child_by_field_name("property")?)))
            }
            _ => None,
        }
    }

    /// the object of `.`/`[` without the binary-operator defect.
    fn real_object<'t>(&self, node: Node<'t>) -> Node<'t> {
        let mut n = unwrap(node);
        while n.kind() == "binary_expression" {
            match n.child_by_field_name("right") {
                Some(r) => n = unwrap(r),
                None => break,
            }
        }
        n
    }

    /// a name (`f`, `L.f`, `this.f`) used as a value may be a function.
    fn named_function(&mut self, value: Node) {
        let value = unwrap(value);
        let (qualifier, name) = match value.kind() {
            "identifier" => (None, self.text(value)),
            "member_expression" => {
                let Some(object) = value.child_by_field_name("object").map(unwrap).filter(|o| o.kind() == "identifier" || self.text(*o) == "this") else { return };
                let Some(property) = value.child_by_field_name("property") else { return };
                (Some(self.text(object)), self.text(property))
            }
            _ => return,
        };
        let first = qualifier.as_ref().unwrap_or(&name);
        if !self.is_local(first) && !self.state_types.contains_key(first) {
            self.site(name, qualifier, "value", 0, value);
            self.model.sites.last_mut().into_iter().for_each(|s| s.value = true);
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "assignment_expression" | "return_statement" | "variable_declaration_statement" => {
                let value = match node.kind() {
                    "assignment_expression" => node.child_by_field_name("right"),
                    "return_statement" => named(node).into_iter().next(),
                    _ => node.child_by_field_name("value"),
                };
                value.into_iter().for_each(|v| self.named_function(v));
                for child in named(node) {
                    self.walk(child);
                }
            }
            "call_expression" => {
                let args = count_args(&named(node));
                if let Some(mut f) = node.child_by_field_name("function").map(unwrap) {
                    // `f{value: v}(…)` is read as a struct expression (a struct literal is
                    // never callable): the callee is its `type`, the option values are expressions
                    if f.kind() == "struct_expression" {
                        for option in named(f).into_iter().filter(|c| c.kind() == "struct_field_assignment") {
                            if let Some(value) = option.child_by_field_name("value") {
                                self.walk(value);
                            }
                        }
                        match f.child_by_field_name("type") {
                            Some(t) => f = unwrap(t),
                            None => return,
                        }
                    }
                    match f.kind() {
                        "identifier" => {
                            let name = self.text(f);
                            self.site(name, None, "call", args, f);
                            self.site_arg_types(node);
                        }
                        "member_expression" => {
                            let object = f.child_by_field_name("object");
                            let property = f.child_by_field_name("property");
                            if let (Some(o), Some(p)) = (object, property) {
                                let real = self.real_object(o);
                                let name = self.text(p);
                                let qualifier = self.path(real);
                                // a member of a computed value: never a name lookup
                                let kind = if qualifier.is_some() { "call" } else { "member" };
                                // a computed receiver or a path rooted at a value
                                let rooted_at_value = qualifier.as_deref().is_some_and(|q| {
                                    let first = q.split('.').next().unwrap_or("");
                                    q.contains('.') && (self.is_local(first) || self.state_types.contains_key(first) || self.inherited_name(first))
                                });
                                let chain = if kind == "member" || rooted_at_value { self.receiver_chain(o, 0).filter(|c| c.len() > 1 || c.iter().any(|s| s.get("call").is_some())) } else { None };
                                self.site(name, qualifier, kind, args, p);
                                if let Some(site) = self.model.sites.last_mut() {
                                    site.receiver_chain = chain;
                                }
                                self.site_arg_types(node);
                                // the other operands of a mis-associated binary object
                                self.walk_defective_operands(o);
                                if self.path(real).is_none() {
                                    self.walk(real);
                                }
                            }
                        }
                        "new_expression" => {
                            if let Some(t) = f.child_by_field_name("name") {
                                let text = self.text(t);
                                if !text.contains('[') {
                                    let (qualifier, name) = match text.rsplit_once('.') {
                                        Some((q, n)) => (Some(q.to_owned()), n.to_owned()),
                                        None => (None, text.clone()),
                                    };
                                    self.site(name, qualifier, "new", args, t);
                                }
                            }
                        }
                        _ => self.walk(f),
                    }
                }
                for arg in named(node).into_iter().filter(|c| c.kind() == "call_argument") {
                    named(arg).into_iter().next().into_iter().for_each(|v| self.named_function(v));
                    self.walk(arg);
                }
            }
            "member_expression" => {
                if let Some(o) = node.child_by_field_name("object") {
                    self.walk_defective_operands(o);
                    self.walk(self.real_object(o));
                }
            }
            "array_access" | "slice_access" => {
                for child in named(node) {
                    if Some(child) == node.child_by_field_name("base") {
                        self.walk_defective_operands(child);
                        self.walk(self.real_object(child));
                    } else {
                        self.walk(child);
                    }
                }
            }
            "function_definition" => self.function(node, "function"),
            _ => {
                for child in named(node) {
                    self.walk(child);
                }
            }
        }
    }

    /// The left operands of an unparenthesized binary object.
    fn walk_defective_operands(&mut self, node: Node) {
        let mut n = unwrap(node);
        while n.kind() == "binary_expression" {
            if let Some(l) = n.child_by_field_name("left") {
                self.walk(l);
            }
            match n.child_by_field_name("right") {
                Some(r) => n = unwrap(r),
                None => break,
            }
        }
    }
}

/// The arguments of a call: `f(a, b)` has two, `f({x: a, y: b})` (named) too.
fn count_args(children: &[Node]) -> usize {
    children
        .iter()
        .filter(|c| c.kind() == "call_argument")
        .map(|c| {
            let fields = named(*c).iter().filter(|a| a.kind() == "call_struct_argument").count();
            if fields > 0 { fields } else { 1 }
        })
        .sum()
}

/// A type as written without spaces, `uint`/`int`/`byte` spelled `uint256`/`int256`/`bytes1`.
fn canonical_type(text: &str) -> String {
    let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        out.push_str(match word.as_str() {
            "uint" => "uint256",
            "int" => "int256",
            "byte" => "bytes1",
            w => w,
        });
        word.clear();
    };
    for ch in compact.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '$' {
            word.push(ch);
        } else {
            flush(&mut word, &mut out);
            if ch != ' ' {
                out.push(ch);
            } else {
                out.push(' ');
            }
        }
    }
    flush(&mut word, &mut out);
    // spaces matter only between words (`address payable`)
    let chars: Vec<char> = out.chars().collect();
    chars
        .iter()
        .enumerate()
        .filter(|(i, c)| **c != ' ' || (*i > 0 && *i + 1 < chars.len() && chars[i - 1].is_alphanumeric() && chars[i + 1].is_alphanumeric()))
        .map(|(_, c)| *c)
        .collect()
}

/// Cyclomatic complexity of a function body (the rules of the previous visitor).
fn complexity(body: Node, source: &[u8]) -> ComplexityMetrics {
    fn visit(node: Node, source: &[u8], builder: &mut ComplexityBuilder) {
        match node.kind() {
            "if_statement" => {
                builder.add_branch();
                builder.enter_scope();
            }
            "else_clause" => builder.add_branch(),
            "for_statement" | "while_statement" | "do_while_statement" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "try_statement" => {
                builder.add_exception_handler();
                builder.enter_scope();
            }
            "binary_expression" => {
                let text = node.utf8_text(source).unwrap_or("");
                if text.contains("&&") || text.contains("||") {
                    builder.add_logical_operator();
                }
            }
            "return_statement" => builder.add_early_return(),
            _ => {}
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            visit(child, source, builder);
        }
        if matches!(node.kind(), "if_statement" | "for_statement" | "while_statement" | "do_while_statement" | "try_statement") {
            builder.exit_scope();
        }
    }
    let mut builder = ComplexityBuilder::new();
    visit(body, source, &mut builder);
    builder.build()
}

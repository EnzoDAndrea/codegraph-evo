// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the imports, types,
//! extensions, functions and call sites of one Swift file, with the local names that shadow
//! a name and the `#if` regions around declarations and sites; for a SwiftPM manifest
//! (`Package.swift`, `Package@swift-*.swift`) its targets.

use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use serde::Serialize;
use std::collections::HashSet;
use tree_sitter::Node;

#[derive(Debug, Clone, Serialize)]
pub struct Import {
    pub module: String,
    pub testable: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TypeDecl {
    /// Qualified with the enclosing types (`Outer.Inner`); for an extension the extended
    /// type as written, without generic arguments.
    pub name: String,
    /// class | struct | enum | actor | protocol | extension
    pub kind: &'static str,
    pub outer: Option<usize>,
    /// Inherited types and conformances as written, without generic arguments.
    pub inherits: Vec<String>,
    pub is_final: bool,
    pub visibility: &'static str,
    /// Names of stored and computed properties.
    pub members: Vec<String>,
    /// Enum cases.
    pub cases: Vec<String>,
    /// (case, payload types as written) of an enum
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub case_payloads: Vec<(String, Vec<String>)>,
    /// (name, annotated type) of the stored instance properties with a non-optional type
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stored_types: Vec<(String, String)>,
    /// Nested type names.
    pub nested: Vec<String>,
    /// Type aliases and associated types.
    pub aliases: Vec<String>,
    /// the parameters of the memberwise initializer Swift synthesizes for a struct without an
    /// `init` in its primary declaration (the stored instance properties, in order).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memberwise: Option<Vec<Param>>,
    pub conditional: bool,
    pub line_start: usize,
    pub line_end: usize,
    /// (element, attribute as written) of the type and its stored properties
    #[serde(skip)]
    pub annotations: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Param {
    /// External label; None for `_`.
    pub label: Option<String>,
    pub default: bool,
    pub variadic: bool,
    /// The type is a function type (a trailing closure can fill it).
    pub function: bool,
    /// The type is a named type that may alias a function type.
    pub alias: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Function {
    /// Base name (`make`, `init`, `deinit`, `==`).
    pub name: String,
    /// func | init | deinit | operator
    pub kind: &'static str,
    /// The type or extension declaring it.
    pub owner: Option<usize>,
    /// The function declaring it (a local function).
    pub local_of: Option<usize>,
    pub params: Vec<Param>,
    pub is_static: bool,
    /// `class func` / `class var` (overridable type member).
    pub is_class: bool,
    pub is_final: bool,
    pub is_override: bool,
    pub visibility: &'static str,
    /// A protocol requirement.
    pub requirement: bool,
    pub has_body: bool,
    pub conditional: bool,
    /// the `#if` branch conditions around the declaration, outermost first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<String>,
    pub line_start: usize,
    pub line_end: usize,
    /// Line and byte column (0-based) of the name token.
    pub name_line: usize,
    pub name_col: usize,
    pub signature: String,
    pub parameters: Vec<String>,
    #[serde(skip)]
    pub complexity: Option<ComplexityMetrics>,
    /// (element, attribute as written) of the function and its parameters
    #[serde(skip)]
    pub annotations: Vec<(String, String)>,
}

impl Function {
    /// `make(x:_:)`: the base name with the argument labels, as the compiler names it.
    pub fn full_name(&self) -> String {
        if self.kind == "deinit" {
            return "deinit".to_owned();
        }
        let labels: String = self.params.iter().map(|p| format!("{}:", p.label.as_deref().unwrap_or("_"))).collect();
        format!("{}({labels})", self.name)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Site {
    pub name: String,
    /// Argument labels in order (None: unlabeled), trailing closures included.
    pub labels: Vec<Option<String>>,
    /// Number of trailing closures (the last entries of `labels`).
    pub trailing: usize,
    /// plain (`f(…)`) | self | super | Self | type (`T.f(…)`, `T` a path of names) | value
    /// (`x.f(…)` on a computed value) | implicit (`.f(…)`) | init (`T<A>(…)`: the
    /// initializer of the type path in `qualifier`)
    pub form: &'static str,
    pub qualifier: Option<String>,
    pub local: bool,
    /// The innermost type or extension around the site.
    pub owner: Option<usize>,
    pub static_context: bool,
    pub conditional: bool,
    /// the `#if` branch conditions around the site, outermost first.
    pub conditions: Vec<String>,
    pub caller: Option<usize>,
    pub line: usize,
    pub col: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    /// the kind of the only argument when it is an unlabeled literal (string, integer, float,
    /// boolean, array, dictionary, nil).
    pub literal: Option<&'static str>,
    /// (subject property, through `self.`, case, payload index) of the receiver name
    pub case_receiver: Option<(String, bool, String, usize)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Target {
    pub name: String,
    /// target | testTarget | executableTarget | macro | plugin | binaryTarget | systemLibrary
    pub kind: String,
    pub path: Option<String>,
    pub exclude: Vec<String>,
    pub sources: Option<Vec<String>>,
    pub dependencies: Vec<String>,
}

/// a `typealias` declaration of the file or of a type body, for its Type node. Not serialized into `swift_model`
/// (the resolver reads `typealiases` and `TypeDecl::aliases`, unchanged).
#[derive(Debug, Clone)]
pub struct AliasDecl {
    pub name: String,
    /// typealias | associatedtype
    pub kind: &'static str,
    /// The type (or extension) whose body declares it.
    pub owner: Option<usize>,
    pub visibility: &'static str,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Model {
    pub imports: Vec<Import>,
    pub types: Vec<TypeDecl>,
    pub functions: Vec<Function>,
    /// Top-level names that are not functions or types (variables, constants).
    pub globals: Vec<String>,
    /// Top-level type aliases: (name, aliased type without generic arguments).
    pub typealiases: Vec<(String, String)>,
    /// For a SwiftPM manifest, its targets.
    pub targets: Option<Vec<Target>>,
    #[serde(skip)]
    pub sites: Vec<Site>,
    #[serde(skip)]
    pub alias_decls: Vec<AliasDecl>,
    /// enum cases, for their search-only nodes (never serialized: the resolver reads `TypeDecl::cases`)
    #[serde(skip)]
    pub case_decls: Vec<CaseDecl>,
}

/// one `case` name of an enum (or of an extension of one).
#[derive(Debug, Clone)]
pub struct CaseDecl {
    pub name: String,
    pub owner: usize,
    pub line_start: usize,
    pub line_end: usize,
}

/// binary expressions of tree-sitter-swift (fields `lhs`, `op`, `rhs`).
const BINARY_EXPRESSIONS: &[&str] = &[
    "additive_expression",
    "multiplicative_expression",
    "comparison_expression",
    "equality_expression",
    "conjunction_expression",
    "disjunction_expression",
    "infix_expression",
    "bitwise_operation",
];

fn named(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|n| !matches!(n.kind(), "comment" | "multiline_comment")).collect()
}

fn children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

fn line(node: Node) -> usize {
    node.start_position().row + 1
}

fn end_line(node: Node) -> usize {
    let end = node.end_position();
    if end.column == 0 && end.row > node.start_position().row { end.row } else { end.row + 1 }
}

/// A type as written without generic arguments (`Result<A, B>` -> `Result`, `A.B` stays).
fn type_path(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    let mut previous = ' ';
    for ch in text.chars() {
        match ch {
            '<' => depth += 1,
            // `->` inside generic arguments is not a closing bracket
            '>' if previous != '-' => depth -= 1,
            c if depth == 0 && !c.is_whitespace() => out.push(c),
            _ => {}
        }
        previous = ch;
    }
    out
}

struct Builder<'s> {
    source: &'s [u8],
    model: Model,
    owner: Option<usize>,
    caller: Option<usize>,
    static_context: bool,
    /// `#if` nesting around the current node.
    cond: usize,
    /// per open `#if`, the conditions of its earlier branches and of the current one
    /// (None for `#else`).
    conds: Vec<(Vec<String>, Option<String>)>,
    /// Function bodies around the current node (a function declared inside one is local).
    function_depth: usize,
    locals: Vec<HashSet<String>>,
    /// per enclosing `switch` entry, name -> (subject property, through `self.`, case,
    /// payload index) of the names its single pattern binds
    case_frames: Vec<std::collections::HashMap<String, (String, bool, String, usize)>>,
}

pub fn analyze(root: Node, source: &[u8], manifest: bool) -> Model {
    let mut b = Builder { source, model: Model::default(), owner: None, caller: None, static_context: false, cond: 0, conds: Vec::new(), function_depth: 0, locals: Vec::new(), case_frames: Vec::new() };
    b.list(&named(root), true);
    if manifest {
        b.model.targets = Some(targets(root, source));
    }
    b.model
}

impl<'s> Builder<'s> {
    fn text(&self, node: Node) -> String {
        let t = node.utf8_text(self.source).unwrap_or("");
        // an escaped identifier (`` `open` ``, `` `protocol` ``) names the identifier itself
        if matches!(node.kind(), "simple_identifier" | "value_argument_label" | "type_identifier") && t.len() > 2 && t.starts_with('`') && t.ends_with('`') {
            return t[1..t.len() - 1].to_owned();
        }
        t.to_owned()
    }

    /// The members or statements of one list, in order, tracking `#if` regions (directives
    /// are siblings of the code they guard).
    fn list(&mut self, items: &[Node], top: bool) {
        let saved = self.cond;
        for &item in items {
            if item.kind() == "directive" {
                let t = self.text(item);
                self.directive(t.trim_start(), saved);
                continue;
            }
            if top {
                self.top(item);
            } else {
                self.walk(item);
            }
        }
        self.cond = saved;
        self.conds.truncate(saved);
    }

    /// `#if` / `#elseif` / `#else` / `#endif`: the nesting count and the branch conditions.
    fn directive(&mut self, t: &str, saved: usize) {
        if let Some(c) = t.strip_prefix("#if") {
            self.cond += 1;
            self.conds.push((Vec::new(), Some(c.trim().to_owned())));
        } else if let Some(c) = t.strip_prefix("#elseif") {
            if self.conds.len() > saved {
                let (prev, cur) = self.conds.last_mut().unwrap();
                prev.extend(cur.take());
                *cur = Some(c.trim().to_owned());
            }
        } else if t.starts_with("#else") {
            if self.conds.len() > saved {
                let (prev, cur) = self.conds.last_mut().unwrap();
                prev.extend(cur.take());
            }
        } else if t.starts_with("#endif") {
            self.cond = self.cond.saturating_sub(1).max(saved);
            if self.conds.len() > saved {
                self.conds.pop();
            }
        }
    }

    /// The branch conditions around the current node, as `!(A) && B` for `#elseif B` after `#if A`.
    fn conditions(&self) -> Vec<String> {
        self.conds
            .iter()
            .map(|(prev, cur)| prev.iter().map(|p| format!("!({p})")).chain(cur.clone()).collect::<Vec<_>>().join(" && "))
            .collect()
    }

    fn top(&mut self, node: Node) {
        match node.kind() {
            "import_declaration" => {
                let text = self.text(node);
                let testable = text.contains("@testable");
                let module = named(node)
                    .into_iter()
                    .find(|c| c.kind() == "identifier")
                    .map(|c| self.text(c).split('.').next().unwrap_or("").to_owned())
                    .unwrap_or_default();
                self.model.imports.push(Import { module, testable });
            }
            "property_declaration" => {
                for n in self.pattern_names(node) {
                    self.model.globals.push(n);
                }
                self.walk(node);
            }
            "typealias_declaration" => {
                let name = node.child_by_field_name("name").map(|n| type_path(&self.text(n)));
                let value = node.child_by_field_name("value").map(|v| type_path(&self.text(v)));
                self.alias_decl(node, None);
                if let (Some(n), Some(v)) = (name, value) {
                    self.model.typealiases.push((n, v));
                }
            }
            _ => self.walk(node),
        }
    }

    /// a `typealias` of the file (`owner` None) or of a type body, for its Type node.
    fn alias_decl(&mut self, node: Node, owner: Option<usize>) {
        let Some(name) = node.child_by_field_name("name").map(|n| type_path(&self.text(n))).filter(|n| !n.is_empty()) else { return };
        let (visibility, ..) = self.modifiers(node);
        let kind = if node.kind() == "associatedtype_declaration" { "associatedtype" } else { "typealias" };
        self.model.alias_decls.push(AliasDecl { name, kind, owner, visibility, line_start: line(node), line_end: end_line(node) });
    }

    /// Modifiers and keywords of a declaration: (visibility, static, class, final,
    /// override).
    /// the attributes written on `node` (`@objc`, `@MainActor`, property wrappers, …).
    fn attributes_of(&self, node: Node) -> Vec<String> {
        let mut out = Vec::new();
        for c in children(node) {
            if c.kind() == "attribute" {
                out.push(self.text(c));
            } else if c.kind() == "modifiers" {
                out.extend(children(c).into_iter().filter(|m| m.kind() == "attribute").map(|m| self.text(m)));
            }
        }
        out
    }

    fn type_attributes(&self, node: Node) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self.attributes_of(node).into_iter().map(|a| ("type".to_owned(), a)).collect();
        if let Some(body) = node.child_by_field_name("body") {
            for member in children(body).into_iter().filter(|m| m.kind() == "property_declaration") {
                let name = member
                    .child_by_field_name("name")
                    .map(|n| self.text(n))
                    .or_else(|| children(member).into_iter().find(|c| c.kind() == "pattern").map(|c| self.text(c)))
                    .unwrap_or_default();
                let name = name.trim_start_matches("let ").trim_start_matches("var ").to_owned();
                out.extend(self.attributes_of(member).into_iter().map(|a| (format!("field:{name}"), a)));
            }
        }
        out
    }

    fn function_attributes(&self, node: Node, element: &str) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self.attributes_of(node).into_iter().map(|a| (element.to_owned(), a)).collect();
        for parameter in children(node).into_iter().filter(|c| c.kind() == "parameter") {
            let name = parameter.child_by_field_name("name").map(|n| self.text(n)).unwrap_or_default();
            out.extend(self.attributes_of(parameter).into_iter().map(|a| (format!("parameter:{name}"), a)));
        }
        out
    }

    fn modifiers(&self, node: Node) -> (&'static str, bool, bool, bool, bool) {
        let mut visibility = "internal";
        let (mut is_static, mut is_class, mut is_final, mut is_override) = (false, false, false, false);
        for c in children(node) {
            match c.kind() {
                "modifiers" => {
                    for m in children(c) {
                        let t = self.text(m);
                        match t.as_str() {
                            "static" => is_static = true,
                            "class" => is_class = true,
                            "final" => is_final = true,
                            "override" => is_override = true,
                            "private" => visibility = "private",
                            "fileprivate" => visibility = "fileprivate",
                            "internal" => visibility = "internal",
                            "package" => visibility = "package",
                            "public" => visibility = "public",
                            "open" => visibility = "open",
                            _ => {}
                        }
                    }
                }
                "class" => is_class = true,
                "static" => is_static = true,
                _ => {}
            }
        }
        (visibility, is_static, is_class, is_final, is_override)
    }

    fn type_decl(&mut self, node: Node) {
        let keyword = children(node)
            .into_iter()
            .find(|c| matches!(c.kind(), "class" | "struct" | "enum" | "actor" | "extension" | "protocol"))
            .map(|c| c.kind())
            .unwrap_or(if node.kind() == "protocol_declaration" { "protocol" } else { "class" });
        let kind: &'static str = match keyword {
            "struct" => "struct",
            "enum" => "enum",
            "actor" => "actor",
            "extension" => "extension",
            "protocol" => "protocol",
            _ => "class",
        };
        let raw = node.child_by_field_name("name").map(|n| type_path(&self.text(n))).unwrap_or_default();
        let name = match (kind, self.owner) {
            ("extension", _) | (_, None) => raw,
            (_, Some(o)) => format!("{}.{}", self.model.types[o].name, raw),
        };
        let inherits: Vec<String> = children(node)
            .into_iter()
            .filter(|c| c.kind() == "inheritance_specifier")
            .filter_map(|c| c.child_by_field_name("inherits_from").map(|t| type_path(&self.text(t))))
            .collect();
        let (visibility, _, _, is_final, _) = self.modifiers(node);
        if let Some(o) = self.owner {
            let short = name.rsplit('.').next().unwrap_or("").to_owned();
            self.model.types[o].nested.push(short);
        }
        self.model.types.push(TypeDecl {
            name,
            kind,
            outer: self.owner,
            inherits,
            is_final,
            visibility,
            members: Vec::new(),
            cases: Vec::new(),
            case_payloads: Vec::new(),
            stored_types: Vec::new(),
            nested: Vec::new(),
            aliases: Vec::new(),
            memberwise: None,
            conditional: self.cond > 0,
            line_start: line(node),
            line_end: end_line(node),
            annotations: self.type_attributes(node),
        });
        let index = self.model.types.len() - 1;
        // a local type does not capture the locals around it: its methods are members; its
        // generic parameters shadow types of the same name
        let saved = (self.owner.replace(index), self.static_context, std::mem::take(&mut self.locals), self.function_depth);
        self.static_context = false;
        self.function_depth = 0;
        self.locals.push(self.generics(node));
        if let Some(body) = node.child_by_field_name("body") {
            let members = named(body);
            self.members(&members, index);
        }
        self.owner = saved.0;
        self.static_context = saved.1;
        self.locals = saved.2;
        self.function_depth = saved.3;
    }

    fn members(&mut self, items: &[Node], index: usize) {
        let saved = self.cond;
        let mut stored: Vec<Param> = Vec::new();
        let mut declares_init = false;
        for &m in items {
            match m.kind() {
                "directive" => {
                    let t = self.text(m);
                    self.directive(t.trim_start(), saved);
                }
                "property_declaration" | "protocol_property_declaration" => {
                    let names = self.pattern_names(m);
                    if m.kind() == "property_declaration" && m.child_by_field_name("computed_value").is_none() {
                        let (_, is_static, is_class, _, _) = self.modifiers(m);
                        let binding = children(m).into_iter().find(|c| c.kind() == "value_binding_pattern").map(|c| self.text(c)).unwrap_or_default();
                        let has_value = m.child_by_field_name("value").is_some();
                        let annotation = children(m).into_iter().find(|c| c.kind() == "type_annotation");
                        let optional = annotation.is_some_and(|a| a.child_by_field_name("name").is_some_and(|t| t.kind() == "optional_type"));
                        let function = annotation.is_some_and(|a| a.child_by_field_name("name").is_some_and(|t| t.kind() == "function_type"));
                        let lazy = self.text(m).trim_start().starts_with("lazy") || children(m).into_iter().any(|c| c.kind() == "modifiers" && self.text(c).contains("lazy"));
                        // `let/var p: T` (one name, a non-optional named type)
                        if let ([name], Some(t)) = (names.as_slice(), annotation.and_then(|a| a.child_by_field_name("name")).filter(|t| t.kind() == "user_type")) {
                            if !(is_static || is_class) {
                                let ty = self.text(t);
                                self.model.types[index].stored_types.push((name.clone(), ty));
                            }
                        }
                        // a `let` with an initial value is no parameter; a `var` with one, an optional or a lazy one has a default
                        if !(is_static || is_class) && !(binding.starts_with("let") && has_value) {
                            for name in &names {
                                stored.push(Param {
                                    label: Some(name.clone()),
                                    default: binding.starts_with("var") && (has_value || optional || lazy),
                                    variadic: false,
                                    function,
                                    alias: false,
                                });
                            }
                        }
                    }
                    self.model.types[index].members.extend(names);
                    let (_, is_static, is_class, _, _) = self.modifiers(m);
                    let saved_static = self.static_context;
                    self.static_context = is_static || is_class;
                    self.walk(m);
                    self.static_context = saved_static;
                }
                "enum_entry" => {
                    for c in children(m) {
                        if m.field_name_for_child(child_index(m, c)) == Some("name") {
                            let t = self.text(c);
                            self.model.case_decls.push(CaseDecl { name: t.clone(), owner: index, line_start: line(c), line_end: end_line(c) });
                            self.model.types[index].cases.push(t.clone());
                            self.model.types[index].case_payloads.push((t, Vec::new()));
                        } else if c.kind() == "enum_type_parameters" {
                            // the payload types, in order
                            let types: Vec<String> = children(c)
                                .into_iter()
                                .filter(|x| c.field_name_for_child(child_index(c, *x)) == Some("name"))
                                .map(|x| self.text(x))
                                .collect();
                            if let Some(last) = self.model.types[index].case_payloads.last_mut() {
                                last.1 = types;
                            }
                        }
                    }
                    self.walk(m);
                }
                "typealias_declaration" | "associatedtype_declaration" => {
                    // typealias; associatedtype
                    self.alias_decl(m, Some(index));
                    if let Some(n) = m.child_by_field_name("name") {
                        let t = type_path(&self.text(n));
                        self.model.types[index].aliases.push(t);
                    }
                }
                "class_declaration" | "protocol_declaration" => self.type_decl(m),
                "function_declaration" | "protocol_function_declaration" | "init_declaration" | "deinit_declaration" => {
                    declares_init |= m.kind() == "init_declaration";
                    self.function(m)
                }
                "subscript_declaration" => self.walk(m),
                _ => self.walk(m),
            }
        }
        if self.model.types[index].kind == "struct" && !declares_init && !stored.is_empty() {
            self.model.types[index].memberwise = Some(stored);
        }
        self.cond = saved;
        self.conds.truncate(saved);
    }

    /// Names bound by the pattern(s) of a property or binding.
    fn pattern_names(&self, node: Node) -> Vec<String> {
        let mut out = Vec::new();
        for c in children(node) {
            let field = node.field_name_for_child(child_index(node, c));
            if field == Some("name") || field == Some("bound_identifier") || c.kind() == "pattern" {
                self.collect_identifiers(c, &mut out);
            }
        }
        out
    }

    fn collect_identifiers(&self, node: Node, out: &mut Vec<String>) {
        match node.kind() {
            "simple_identifier" => out.push(self.text(node)),
            // a type annotation or a value is not a bound name
            "type_annotation" | "user_type" | "call_expression" | "navigation_expression" => {}
            _ => {
                for c in named(node) {
                    self.collect_identifiers(c, out);
                }
            }
        }
    }

    fn params(&self, node: Node) -> (Vec<Param>, Vec<String>) {
        let mut params = Vec::new();
        let mut names = Vec::new();
        let kids = children(node);
        for (i, c) in kids.iter().enumerate() {
            match node.field_name_for_child(i as u32) {
                Some("default_value") => {
                    if let Some(p) = params.last_mut() {
                        let p: &mut Param = p;
                        p.default = true;
                    }
                    continue;
                }
                _ => {}
            }
            if c.kind() != "parameter" {
                continue;
            }
            let mut external = None;
            let mut internal = None;
            for (j, pc) in children(*c).iter().enumerate() {
                match c.field_name_for_child(j as u32) {
                    Some("external_name") => external = Some(self.text(*pc)),
                    Some("name") if pc.kind() == "simple_identifier" && internal.is_none() => internal = Some(self.text(*pc)),
                    _ => {}
                }
            }
            let label = match external.or_else(|| internal.clone()) {
                Some(l) if l == "_" => None,
                other => other,
            };
            let text = self.text(*c);
            let ty = c.child_by_field_name("name").filter(|t| t.kind() != "simple_identifier");
            let ty_text = children(*c).into_iter().filter(|t| matches!(t.kind(), "user_type" | "optional_type")).map(|t| self.text(t)).next().or(ty.map(|t| self.text(t))).unwrap_or_default();
            let function = text.contains("->");
            let alias = !function && ty_text.trim_start_matches(['(', '@']).chars().next().is_some_and(|ch| ch.is_uppercase() || ch == '_');
            params.push(Param { label, default: false, variadic: text.trim_end().ends_with("..."), function, alias });
            names.push(internal.unwrap_or_default());
        }
        (params, names)
    }

    fn function(&mut self, node: Node) {
        let kind: &'static str = match node.kind() {
            "init_declaration" => "init",
            "deinit_declaration" => "deinit",
            _ => "func",
        };
        let name_node = node.child_by_field_name("name").filter(|n| n.kind() == "simple_identifier");
        let (name, kind, name_pos) = match (kind, name_node) {
            ("init", _) => ("init".to_owned(), "init", children(node).into_iter().find(|c| c.kind() == "init").unwrap_or(node)),
            ("deinit", _) => ("deinit".to_owned(), "deinit", children(node).into_iter().find(|c| c.kind() == "deinit").unwrap_or(node)),
            (_, Some(n)) => (self.text(n), "func", n),
            (_, None) => {
                // an operator: the token after `func`
                let kids = children(node);
                let at = kids.iter().position(|c| c.kind() == "func").map(|p| p + 1);
                match at.and_then(|p| kids.get(p)) {
                    Some(op) => (self.text(*op), "operator", *op),
                    None => return,
                }
            }
        };
        let (mut params, names) = self.params(node);
        if kind == "operator" {
            // operator parameters have no argument labels
            for p in &mut params {
                p.label = None;
            }
        }
        let (visibility, is_static, is_class, is_final, is_override) = self.modifiers(node);
        let body = node.child_by_field_name("body");
        let requirement = self.owner.is_some_and(|o| self.model.types[o].kind == "protocol");
        let header_end = body.map(|b| b.start_byte()).unwrap_or(node.end_byte());
        let signature = String::from_utf8_lossy(&self.source[node.start_byte()..header_end]).split_whitespace().collect::<Vec<_>>().join(" ");
        let local_of = if self.function_depth > 0 { self.caller } else { None };
        let p = name_pos.start_position();
        self.model.functions.push(Function {
            name: name.clone(),
            kind,
            owner: if local_of.is_some() { None } else { self.owner },
            local_of,
            params,
            is_static: is_static || (kind == "operator" && self.owner.is_some()),
            is_class,
            is_final,
            is_override,
            visibility,
            requirement,
            has_body: body.is_some(),
            conditional: self.cond > 0,
            conditions: self.conditions(),
            line_start: line(node),
            line_end: end_line(node),
            name_line: p.row + 1,
            name_col: p.column,
            signature,
            parameters: names.clone(),
            complexity: body.map(|b| complexity(b)),
            annotations: self.function_attributes(node, if self.owner.is_some() && local_of.is_none() { "method" } else { "function" }),
        });
        let index = self.model.functions.len() - 1;
        if let Some(scope) = self.locals.last_mut() {
            if local_of.is_some() {
                scope.insert(name);
            }
        }
        let saved = (self.caller.replace(index), self.static_context);
        self.static_context = is_static || is_class;
        self.function_depth += 1;
        // parameters and generic parameters are locals of the body
        let mut scope: HashSet<String> = names.into_iter().filter(|n| !n.is_empty()).collect();
        scope.extend(self.generics(node));
        self.locals.push(scope);
        for c in named(node) {
            if Some(c) == body {
                continue;
            }
            // default values
            if !matches!(c.kind(), "parameter" | "modifiers" | "simple_identifier" | "type_parameters" | "type_constraints") {
                self.walk(c);
            }
        }
        if let Some(b) = body {
            self.block(b);
        }
        self.locals.pop();
        self.function_depth -= 1;
        self.caller = saved.0;
        self.static_context = saved.1;
    }

    /// Generic parameter names of a declaration (`<T, U: P>`).
    fn generics(&self, node: Node) -> HashSet<String> {
        let mut out = HashSet::new();
        for c in children(node).into_iter().filter(|c| c.kind() == "type_parameters") {
            for p in named(c).into_iter().filter(|p| p.kind() == "type_parameter") {
                if let Some(n) = named(p).into_iter().find(|n| n.kind() == "type_identifier") {
                    out.insert(self.text(n));
                }
            }
        }
        out
    }

    /// A body or block: its bindings are locals of the whole block (a conservative
    /// superset of Swift's scoping, which starts at the declaration).
    fn block(&mut self, node: Node) {
        let mut locals = HashSet::new();
        self.collect_locals(node, &mut locals);
        self.locals.push(locals);
        let items = named(node);
        if let Some(statements) = items.iter().find(|c| c.kind() == "statements") {
            let list = named(*statements);
            self.list(&list, false);
        } else {
            self.list(&items, false);
        }
        self.locals.pop();
    }

    /// the names the single pattern of a `switch` entry binds to the payload of an enum
    /// case of the subject (a property `p` or `self.p` that is no local): `.c(let x, …)` or `let .c(x, …)`, each the
    /// whole payload element; a name the entry's statements bind again is dropped.
    fn case_frame(&self, switch: Node, entry: Node) -> std::collections::HashMap<String, (String, bool, String, usize)> {
        let mut out = std::collections::HashMap::new();
        let subject = switch.child_by_field_name("expr").and_then(|e| match e.kind() {
            "simple_identifier" => Some((self.text(e), false)),
            "navigation_expression" => {
                let target = e.child_by_field_name("target")?;
                let name = e.child_by_field_name("suffix").and_then(|s| s.child_by_field_name("suffix"))?;
                (target.kind() == "self_expression" && name.kind() == "simple_identifier").then(|| (self.text(name), true))
            }
            _ => None,
        });
        let Some((subject, through_self)) = subject.filter(|(s, through_self)| *through_self || self.property_subject(switch, s)) else { return out };
        let patterns: Vec<Node> = named(entry).into_iter().filter(|c| c.kind() == "switch_pattern").collect();
        let [sp] = patterns.as_slice() else { return out };
        let Some(pattern) = named(*sp).into_iter().find(|c| c.kind() == "pattern") else { return out };
        let kids = named(pattern);
        let let_all = kids.iter().any(|k| k.kind() == "value_binding_pattern");
        let Some(case) = kids.iter().find(|k| k.kind() == "simple_identifier").map(|k| self.text(*k)) else { return out };
        for (i, sub) in kids.iter().filter(|k| k.kind() == "pattern").enumerate() {
            let inner = named(*sub);
            let bound = match inner.as_slice() {
                [id] if let_all && id.kind() == "simple_identifier" => Some(self.text(*id)),
                [b, id] if !let_all && b.kind() == "value_binding_pattern" && id.kind() == "simple_identifier" => Some(self.text(*id)),
                _ => None,
            };
            if let Some(name) = bound {
                out.insert(name, (subject.clone(), through_self, case.clone(), i));
            }
        }
        let mut again = HashSet::new();
        for part in named(entry).into_iter().filter(|c| c.kind() == "statements") {
            self.collect_locals(part, &mut again);
        }
        out.retain(|name, _| !again.contains(name));
        out
    }

    /// a bare `switch` subject names a property: no binding of the enclosing function
    /// (parameters included) other than the patterns of this very `switch` uses the name, and at most one local scope
    /// around (the function's, through those patterns) contains it.
    fn property_subject(&self, switch: Node, subject: &str) -> bool {
        let mut function = switch.parent();
        while let Some(f) = function.filter(|f| !matches!(f.kind(), "function_declaration" | "init_declaration" | "lambda_literal")) {
            if matches!(f.kind(), "class_declaration" | "protocol_declaration" | "source_file") {
                return false;
            }
            function = f.parent();
        }
        let Some(function) = function else { return false };
        let skip: HashSet<usize> = named(switch)
            .into_iter()
            .filter(|e| e.kind() == "switch_entry")
            .flat_map(|e| named(e).into_iter().filter(|c| c.kind() == "switch_pattern").map(|c| c.id()))
            .collect();
        let mut bound = HashSet::new();
        self.collect_locals_skip(function, &skip, &mut bound);
        let mut stack = vec![function];
        while let Some(n) = stack.pop() {
            if n.kind() == "parameter" {
                if let Some(name) = n.child_by_field_name("name") {
                    bound.insert(self.text(name));
                }
            }
            if n.kind() != "function_body" && n.kind() != "statements" {
                stack.extend(named(n));
            }
        }
        !bound.contains(subject) && self.locals.iter().filter(|l| l.contains(subject)).count() <= 1
    }

    fn collect_locals(&self, node: Node, out: &mut HashSet<String>) {
        self.collect_locals_skip(node, &HashSet::new(), out)
    }

    fn collect_locals_skip(&self, node: Node, skip: &HashSet<usize>, out: &mut HashSet<String>) {
        for (i, c) in children(node).iter().enumerate() {
            if skip.contains(&c.id()) {
                continue;
            }
            let field = node.field_name_for_child(i as u32);
            match c.kind() {
                "property_declaration" => {
                    for n in self.pattern_names(*c) {
                        out.insert(n);
                    }
                }
                // local functions and types shadow too; their bodies are other scopes
                "function_declaration" => {
                    if let Some(n) = c.child_by_field_name("name") {
                        out.insert(self.text(n));
                    }
                    continue;
                }
                "class_declaration" | "protocol_declaration" => {
                    if let Some(n) = c.child_by_field_name("name") {
                        out.insert(type_path(&self.text(n)));
                    }
                    continue;
                }
                "lambda_parameter" => {
                    if let Some(n) = c.child_by_field_name("name") {
                        out.insert(self.text(n));
                    }
                }
                "catch_block" => {
                    out.insert("error".to_owned());
                }
                "pattern" => {
                    let mut names = Vec::new();
                    self.collect_identifiers(*c, &mut names);
                    out.extend(names);
                }
                _ => {}
            }
            if field == Some("bound_identifier") {
                out.insert(self.text(*c));
            }
            self.collect_locals_skip(*c, skip, out);
        }
    }

    fn is_local(&self, name: &str) -> bool {
        self.locals.iter().any(|l| l.contains(name))
    }

    fn site(&mut self, name: String, form: &'static str, qualifier: Option<String>, at: Node, call: Node) {
        let (labels, trailing) = self.call_labels(call);
        let arguments: Vec<Node> = named(call)
            .into_iter()
            .filter(|c| matches!(c.kind(), "call_suffix" | "constructor_suffix"))
            .flat_map(|s| named(s).into_iter().filter(|a| a.kind() == "value_arguments"))
            .flat_map(|a| named(a).into_iter().filter(|v| v.kind() == "value_argument"))
            .collect();
        // `f(_:)`, `f(a:b:)` name a function by its full name, no call
        let form = if !arguments.is_empty() && trailing == 0 && arguments.iter().all(|a| a.child_by_field_name("value").is_none()) { "reference" } else { form };
        let literal = match (arguments.as_slice(), trailing) {
            ([a], 0) if a.child_by_field_name("name").is_none() => a.child_by_field_name("value").and_then(|v| match v.kind() {
                "line_string_literal" | "multi_line_string_literal" | "raw_string_literal" => Some("string"),
                "integer_literal" | "hex_literal" | "oct_literal" | "bin_literal" => Some("integer"),
                "real_literal" => Some("float"),
                "boolean_literal" => Some("boolean"),
                "array_literal" => Some("array"),
                "dictionary_literal" => Some("dictionary"),
                _ if self.text(v) == "nil" => Some("nil"),
                _ => None,
            }),
            _ => None,
        };
        let first = match form {
            "plain" => Some(name.as_str()),
            "type" | "init" => qualifier.as_deref().map(|q| q.split('.').next().unwrap_or("")),
            _ => None,
        };
        let local = first.is_some_and(|f| self.is_local(f));
        let p = at.start_position();
        self.model.sites.push(Site {
            name,
            labels,
            trailing,
            form,
            qualifier,
            local,
            owner: self.owner,
            static_context: self.static_context,
            conditional: self.cond > 0,
            conditions: self.conditions(),
            caller: self.caller,
            line: p.row + 1,
            col: p.column,
            start_byte: at.start_byte(),
            end_byte: at.end_byte(),
            literal,
            case_receiver: None,
        });
    }

    /// Argument labels of a call (`call_suffix`): value arguments, then trailing closures
    /// (the first unlabeled, the others with their labels).
    fn call_labels(&self, call: Node) -> (Vec<Option<String>>, usize) {
        let mut labels = Vec::new();
        let mut trailing = 0;
        let Some(suffix) = named(call).into_iter().find(|c| matches!(c.kind(), "call_suffix" | "constructor_suffix")) else { return (labels, 0) };
        let kids = children(suffix);
        let mut pending_label: Option<String> = None;
        for (i, c) in kids.iter().enumerate() {
            match c.kind() {
                "value_arguments" => {
                    for a in named(*c).into_iter().filter(|a| a.kind() == "value_argument") {
                        let label = a.child_by_field_name("name").map(|n| self.text(n));
                        labels.push(label);
                    }
                }
                "lambda_literal" => {
                    trailing += 1;
                    labels.push(pending_label.take());
                }
                "simple_identifier" if suffix.field_name_for_child(i as u32) == Some("name") => pending_label = Some(self.text(*c)),
                _ => {}
            }
        }
        (labels, trailing)
    }

    /// The function part of a call.
    fn callee(&mut self, f: Node, call: Node) {
        match f.kind() {
            "simple_identifier" => {
                let name = self.text(f);
                self.site(name, "plain", None, f, call);
            }
            "navigation_expression" => {
                let target = f.child_by_field_name("target");
                let suffix = f.child_by_field_name("suffix").and_then(|s| s.child_by_field_name("suffix"));
                match (target, suffix) {
                    (Some(t), Some(s)) if s.kind() == "simple_identifier" => {
                        let name = self.text(s);
                        match t.kind() {
                            "self_expression" => self.site(name, "self", None, s, call),
                            "super_expression" => self.site(name, "super", None, s, call),
                            _ => match self.path(t) {
                                Some(p) if p == "Self" => self.site(name, "Self", None, s, call),
                                Some(p) => {
                                    let bound = (!p.contains('.')).then(|| self.case_frames.iter().rev().find_map(|f| f.get(&p).cloned())).flatten();
                                    self.site(name, "type", Some(p), s, call);
                                    if let (Some(b), Some(site)) = (bound, self.model.sites.last_mut()) {
                                        site.case_receiver = Some(b);
                                    }
                                }
                                None => {
                                    self.site(name, "value", None, s, call);
                                    self.walk(t);
                                }
                            },
                        }
                    }
                    _ => self.walk(f),
                }
            }
            "prefix_expression" => {
                let inner = f.child_by_field_name("target");
                if self.text(f).starts_with('.') {
                    // `.f(…)`: an implicit member of the contextual type
                    match inner.filter(|t| t.kind() == "simple_identifier") {
                        Some(n) => {
                            let name = self.text(n);
                            self.site(name, "implicit", None, n, call);
                        }
                        None => self.walk(f),
                    }
                } else {
                    // `!f(x)` / `-g(x)` parse as `(!f)(x)`; the
                    // operand is the callee
                    match inner {
                        Some(n) => self.callee(n, call),
                        None => self.walk(f),
                    }
                }
            }
            // `a(x: 1) + b(1)` parses as `(a(x: 1) + b)(1)`: the call suffix belongs to the rightmost
            // operand, the other operands are expressions (each call a site of its own)
            k if BINARY_EXPRESSIONS.contains(&k) => match (f.child_by_field_name("lhs"), f.child_by_field_name("rhs")) {
                (Some(lhs), Some(rhs)) => {
                    self.walk(lhs);
                    self.callee(rhs, call);
                }
                _ => self.walk(f),
            },
            _ => self.walk(f),
        }
    }

    /// A path of names (`A`, `A.B`), else None.
    fn path(&self, node: Node) -> Option<String> {
        match node.kind() {
            "simple_identifier" => Some(self.text(node)),
            "navigation_expression" => {
                let target = node.child_by_field_name("target")?;
                let suffix = node.child_by_field_name("suffix")?.child_by_field_name("suffix")?;
                if suffix.kind() != "simple_identifier" {
                    return None;
                }
                Some(format!("{}.{}", self.path(target)?, self.text(suffix)))
            }
            _ => None,
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "class_declaration" | "protocol_declaration" => self.type_decl(node),
            "function_declaration" | "init_declaration" | "deinit_declaration" | "protocol_function_declaration" => self.function(node),
            "call_expression" => {
                let kids = named(node);
                if let Some(&f) = kids.first() {
                    self.callee(f, node);
                }
                for c in kids.into_iter().skip(1) {
                    self.walk(c);
                }
            }
            "constructor_expression" => {
                // `T<A>(…)`: the initializer of a generic type
                let ty = node.child_by_field_name("constructed_type").filter(|t| t.kind() == "user_type");
                let at = ty.and_then(|t| named(t).into_iter().filter(|c| c.kind() == "type_identifier").last());
                if let (Some(t), Some(at)) = (ty, at) {
                    let path = type_path(&self.text(t));
                    self.site("init".to_owned(), "init", Some(path), at, node);
                }
                for c in named(node) {
                    if Some(c) != ty {
                        self.walk(c);
                    }
                }
            }
            "computed_property" | "computed_getter" | "computed_setter" | "computed_modify" | "willset_clause" | "didset_clause" => {
                self.block(node)
            }
            "lambda_literal" => {
                let mut locals = HashSet::new();
                self.collect_locals(node, &mut locals);
                self.locals.push(locals);
                for c in named(node) {
                    if c.kind() == "statements" {
                        let list = named(c);
                        self.list(&list, false);
                    } else {
                        self.walk(c);
                    }
                }
                self.locals.pop();
            }
            "statements" => {
                let list = named(node);
                self.list(&list, false);
            }
            "switch_statement" => {
                // a `#if` between cases is parsed inside the statements of the entries
                // around it (`#if` at the end of one, `#endif` at the end of a later one): keep its region across them
                let saved = self.cond;
                for child in named(node) {
                    if child.kind() != "switch_entry" {
                        self.walk(child);
                        continue;
                    }
                    let frame = self.case_frame(node, child);
                    self.case_frames.push(frame);
                    for part in named(child) {
                        if part.kind() != "statements" {
                            self.walk(part);
                            continue;
                        }
                        for item in named(part) {
                            if item.kind() == "directive" {
                                let t = self.text(item);
                                self.directive(t.trim_start(), saved);
                            } else {
                                self.walk(item);
                            }
                        }
                    }
                    self.case_frames.pop();
                }
                self.cond = saved;
                self.conds.truncate(saved);
            }
            _ => {
                let list = named(node);
                self.list(&list, false);
            }
        }
    }
}

fn child_index(parent: Node, child: Node) -> u32 {
    children(parent).iter().position(|c| *c == child).unwrap_or(0) as u32
}

/// the targets of a SwiftPM manifest (`.target(name:path:exclude:sources:
/// dependencies:)` and the other target kinds), string literals only.
fn targets(root: Node, source: &[u8]) -> Vec<Target> {
    fn text(n: Node, s: &[u8]) -> String {
        n.utf8_text(s).unwrap_or("").to_owned()
    }
    fn strings(n: Node, s: &[u8], out: &mut Vec<String>) {
        if n.kind() == "line_string_literal" {
            out.push(text(n, s).trim_matches('"').to_owned());
            return;
        }
        for c in named(n) {
            strings(c, s, out);
        }
    }
    fn visit(n: Node, s: &[u8], out: &mut Vec<Target>) {
        // `products: [.plugin(name:targets:), …]` declares products, not targets (a
        // product named as its plugin target made two modules claim the same files)
        if n.kind() == "value_argument" && n.child_by_field_name("name").is_some_and(|l| text(l, s) == "products") {
            return;
        }
        if n.kind() == "call_expression" {
            let kids = named(n);
            let callee = kids.first().map(|f| text(*f, s)).unwrap_or_default();
            let kind = callee.trim_start_matches('.');
            if callee.starts_with('.') && matches!(kind, "target" | "testTarget" | "executableTarget" | "macro" | "plugin" | "binaryTarget" | "systemLibrary") {
                let mut t = Target { name: String::new(), kind: kind.to_owned(), path: None, exclude: Vec::new(), sources: None, dependencies: Vec::new() };
                if let Some(args) = kids.iter().find(|c| c.kind() == "call_suffix").and_then(|c| named(*c).into_iter().find(|a| a.kind() == "value_arguments")) {
                    for a in named(args).into_iter().filter(|a| a.kind() == "value_argument") {
                        let label = a.child_by_field_name("name").map(|l| text(l, s)).unwrap_or_default();
                        let Some(v) = a.child_by_field_name("value") else { continue };
                        let mut values = Vec::new();
                        strings(v, s, &mut values);
                        match label.as_str() {
                            "name" => t.name = values.into_iter().next().unwrap_or_default(),
                            "path" => t.path = values.into_iter().next(),
                            "exclude" => t.exclude = values,
                            "sources" => t.sources = Some(values),
                            "dependencies" => t.dependencies = values,
                            _ => {}
                        }
                    }
                }
                out.push(t);
                return;
            }
        }
        for c in named(n) {
            visit(c, s, out);
        }
    }
    let mut out = Vec::new();
    visit(root, source, &mut out);
    out
}

/// Cyclomatic complexity of a function body (the rules of the previous visitor).
fn complexity(body: Node) -> ComplexityMetrics {
    fn visit(node: Node, builder: &mut ComplexityBuilder) {
        match node.kind() {
            "if_statement" => {
                builder.add_branch();
                builder.enter_scope();
            }
            "for_statement" | "while_statement" | "repeat_while_statement" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "switch_statement" => builder.enter_scope(),
            "switch_entry" => builder.add_branch(),
            "guard_statement" => {
                builder.add_branch();
                builder.enter_scope();
            }
            "ternary_expression" => builder.add_branch(),
            "conjunction_expression" | "disjunction_expression" => builder.add_logical_operator(),
            "catch_block" => builder.add_exception_handler(),
            _ => {}
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            visit(child, builder);
        }
        if matches!(node.kind(), "if_statement" | "for_statement" | "while_statement" | "repeat_while_statement" | "switch_statement" | "guard_statement") {
            builder.exit_scope();
        }
    }
    let mut builder = ComplexityBuilder::new();
    visit(body, &mut builder);
    builder.build()
}

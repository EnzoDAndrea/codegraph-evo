// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// private AST evidence, no shared IR change.
use codegraph::{CodeGraph, EdgeType, NodeId, PropertyMap};
use codegraph_parser_api::{CodeIR, ParserError};
use std::{collections::HashSet, path::Path};
use tree_sitter::Node;

#[derive(Default)]
pub(crate) struct Evidence {
    pub functions: Vec<Declaration>,
    pub calls: Vec<Site>,
    pub class_ranges: Vec<(usize, usize)>,
    pub interface_ranges: Vec<(usize, usize)>,
    pub synthetic_classes: Vec<(usize, &'static str)>,
    // type declarations and the declaring child of each supertype relation.
    pub package: Option<String>,
    pub types: Vec<TypeDecl>,
    pub inheritance_children: Vec<(usize, usize)>,
    pub implementation_children: Vec<(usize, usize)>,
    /// the `extends` list of each interface (not a field of the grammar's
    /// `interface_declaration`, so absent from `TypeDecl::supers`).
    pub interface_extends: Vec<((usize, usize), Vec<String>)>,
    /// per type declaration, its supertypes as written (type arguments included)
    /// and its type parameters
    pub generic_headers: Vec<((usize, usize), Vec<String>, Vec<String>)>,
    /// every annotation use, with the source range of the node that owns it (the type for
    /// a type or a field, the method or constructor for itself or a parameter), the annotated element
    /// (`type`, `method`, `field:<name>`, `parameter:<name>`) and the annotation as written
    pub annotations: Vec<((usize, usize), String, String)>,
    /// every name a pattern (`instanceof T x`, `case T x`, record pattern) binds in the
    /// file; its flow-dependent scope is not modelled, so such a receiver name is never typed.
    pub pattern_names: HashSet<String>,
}

/// a type declaration with the source range where its simple name is in scope.
pub(crate) struct TypeDecl {
    pub simple: String,
    pub range: (usize, usize),
    /// the fields (constants, enum constants, record components) the type declares
    pub fields: Vec<String>,
    scope: (usize, usize),
    members: Option<(usize, usize)>,
    supers: Vec<String>,
}

pub(crate) struct Declaration {
    pub initializer_kind: Option<&'static str>,
    pub owner: Option<(usize, usize)>,
    /// `class`, `interface`, `enum` or `record` for a named owner type
    owner_kind: Option<&'static str>,
    pub start: usize,
    pub end: usize,
    inherited: bool,
    top_level: bool,
    shadowed: HashSet<String>,
    constructor: bool,
    /// the parent of an anonymous class body (its written type) or of an enum
    /// constant body (the enum's start byte)
    owner_parent: Option<serde_json::Value>,
    /// the method's own type parameters and whether each has a bound
    type_parameters: Vec<(String, bool)>,
}

/// `{kind: "anonymous", superType}` for `new T(…) { … }`, `{kind: "enum_constant", enumStart}`
/// for a constant body of an enum declaration.
fn owner_parent(owner: Node<'_>, source: &[u8]) -> Option<serde_json::Value> {
    match owner.kind() {
        "object_creation_expression" => {
            let written = owner.child_by_field_name("type")?;
            Some(serde_json::json!({"kind": "anonymous", "superType": text(written, source)}))
        }
        "enum_constant" => {
            let declaration = owner.parent().filter(|b| b.kind() == "enum_body")?.parent()?;
            (declaration.kind() == "enum_declaration")
                .then(|| serde_json::json!({"kind": "enum_constant", "enumStart": declaration.start_byte()}))
        }
        _ => None,
    }
}

pub(crate) struct Site {
    /// a receiver that is a variable (`x.m()`, `this.x.m()`) and its declared type
    receiver_variable: Option<String>,
    declared: Option<DeclaredType>,
    deferred: bool,
    caller: usize,
    callee: String,
    name: String,
    receiver: Option<String>,
    arity: usize,
    method: bool,
    line: usize,
    /// the line of the called name (in a chain over several lines not the one the expression starts on)
    name_line: usize,
    column: usize,
    end_line: usize,
    end_column: usize,
    /// `new T(…)` — the written type, and whether the creation has a class body
    constructed: Option<(DeclaredType, bool)>,
    /// `this(…)` / `super(…)`
    delegation: Option<&'static str>,
    /// the static type of each argument the syntax proves
    args: Vec<Option<ArgType>>,
    /// start byte of the call
    start: usize,
}

/// the static type of an argument.
pub(crate) enum ArgType {
    Prim(&'static str),
    Null,
    /// a final JDK type (`java.lang.String`, `java.lang.Class`)
    Jdk(&'static str),
    /// a declared or evaluated type, also a primitive written type
    Declared(DeclaredType),
    /// `this` (the caller's class)
    This,
}

fn primitive(kind: &str, written: &str) -> Option<&'static str> {
    matches!(kind, "integral_type" | "floating_point_type" | "boolean_type").then(|| primitive_text(written)).flatten()
}

/// the static type of the argument expression `node`, when the syntax proves it.
fn arg_type(node: Node<'_>, source: &[u8], depth: usize) -> Option<ArgType> {
    if depth > 8 {
        return None;
    }
    match node.kind() {
        "decimal_integer_literal" | "hex_integer_literal" | "octal_integer_literal" | "binary_integer_literal" => {
            let t = text(node, source);
            Some(ArgType::Prim(if t.ends_with(['l', 'L']) { "long" } else { "int" }))
        }
        "decimal_floating_point_literal" | "hex_floating_point_literal" => {
            let t = text(node, source);
            Some(ArgType::Prim(if t.ends_with(['f', 'F']) { "float" } else { "double" }))
        }
        "true" | "false" => Some(ArgType::Prim("boolean")),
        "character_literal" => Some(ArgType::Prim("char")),
        "string_literal" | "text_block" => Some(ArgType::Jdk("java.lang.String")),
        "null_literal" => Some(ArgType::Null),
        "class_literal" => Some(ArgType::Jdk("java.lang.Class")),
        "this" => Some(ArgType::This),
        "parenthesized_expression" => arg_type(node.named_child(0)?, source, depth + 1),
        "unary_expression" => {
            let operator = text(node.child_by_field_name("operator")?, source);
            let operand = arg_type(node.child_by_field_name("operand")?, source, depth + 1)?;
            match (operator.as_str(), operand) {
                ("-" | "+", ArgType::Prim(p)) if p != "boolean" && p != "char" => Some(ArgType::Prim(p)),
                ("!", ArgType::Prim("boolean")) => Some(ArgType::Prim("boolean")),
                _ => None,
            }
        }
        "binary_expression" => {
            let operator = text(node.child_by_field_name("operator")?, source);
            match operator.as_str() {
                "==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||" => Some(ArgType::Prim("boolean")),
                // string concatenation: one operand is a String
                "+" => {
                    let string = |side: &str| {
                        node.child_by_field_name(side)
                            .and_then(|n| arg_type(n, source, depth + 1))
                            .is_some_and(|t| matches!(t, ArgType::Jdk("java.lang.String")))
                    };
                    (string("left") || string("right")).then_some(ArgType::Jdk("java.lang.String"))
                }
                _ => None,
            }
        }
        "instanceof_expression" => Some(ArgType::Prim("boolean")),
        "cast_expression" => {
            let written = node.child_by_field_name("type")?;
            if let Some(p) = primitive(written.kind(), &text(written, source)) {
                return Some(ArgType::Prim(p));
            }
            matches!(written.kind(), "type_identifier" | "scoped_type_identifier" | "generic_type")
                .then(|| ArgType::Declared(DeclaredType { text: text(written, source), at: written.start_byte(), expr: None }))
        }
        "object_creation_expression" => creation_type(node, source).map(ArgType::Declared),
        "identifier" => declared_type(node, &text(node, source), false, source).map(ArgType::Declared),
        "field_access" if node.child_by_field_name("object").is_some_and(|o| o.kind() == "this") => {
            let field = node.child_by_field_name("field").filter(|f| f.kind() == "identifier")?;
            declared_type(node, &text(field, source), true, source).map(ArgType::Declared)
        }
        "method_invocation" if node.child_by_field_name("object").is_some() => {
            let expr = type_expr(node, source, 1)?;
            Some(ArgType::Declared(DeclaredType { text: String::new(), at: node.start_byte(), expr: Some(Box::new(expr)) }))
        }
        _ => None,
    }
}

/// the type `new T(…)` creates, without a class body and not qualified (`outer.new T()`).
fn creation_type(node: Node<'_>, source: &[u8]) -> Option<DeclaredType> {
    if node.kind() != "object_creation_expression" || node.named_child(0).is_some_and(|c| c.kind() == "primary_expression") {
        return None;
    }
    let mut cursor = node.walk();
    if node.named_children(&mut cursor).any(|c| c.kind() == "class_body") {
        return None;
    }
    let written = node.child_by_field_name("type")?;
    matches!(written.kind(), "type_identifier" | "scoped_type_identifier" | "generic_type")
        .then(|| DeclaredType { text: text(written, source), at: node.start_byte(), expr: None })
}

/// the type written in the declaration of a receiver variable and where it is written.
pub(crate) struct DeclaredType {
    text: String,
    at: usize,
    /// the type is that of an expression (a call chain, an untyped lambda
    /// parameter, a `var` initialized by a call), evaluated by the server with its generic model
    expr: Option<Box<TypeExpr>>,
}

/// a receiver type the server evaluates.
pub(crate) enum TypeExpr {
    /// a variable, parameter or field with a written type
    Declared(DeclaredType),
    /// `on.name(…)` with `arity` arguments
    Call { on: Box<TypeExpr>, name: String, arity: usize },
    /// parameter `parameter` of the untyped lambda that is argument `argument` of `on.name(…)`
    Lambda { on: Box<TypeExpr>, name: String, arity: usize, argument: usize, parameter: usize },
}

fn arguments_of(call: Node<'_>) -> Vec<Node<'_>> {
    call.child_by_field_name("arguments")
        .map(|args| {
            let mut cursor = args.walk();
            args.named_children(&mut cursor).filter(|n| !matches!(n.kind(), "line_comment" | "block_comment")).collect()
        })
        .unwrap_or_default()
}

/// the type expression of a receiver expression (`x`, `this.x`, `a.b(…)`,
/// `(e)`), None for anything else.
fn type_expr(node: Node<'_>, source: &[u8], depth: usize) -> Option<TypeExpr> {
    if depth > 8 {
        return None;
    }
    match node.kind() {
        "identifier" => {
            let declared = declared_type(node, &text(node, source), false, source)?;
            Some(match declared.expr {
                Some(expr) => *expr,
                None => TypeExpr::Declared(declared),
            })
        }
        "field_access" if node.child_by_field_name("object").is_some_and(|o| o.kind() == "this") => {
            let field = node.child_by_field_name("field").filter(|f| f.kind() == "identifier")?;
            let declared = declared_type(node, &text(field, source), true, source)?;
            Some(match declared.expr {
                Some(expr) => *expr,
                None => TypeExpr::Declared(declared),
            })
        }
        "method_invocation" => {
            let on = type_expr(node.child_by_field_name("object")?, source, depth + 1)?;
            let name = text(node.child_by_field_name("name")?, source);
            Some(TypeExpr::Call { on: Box::new(on), name, arity: arguments_of(node).len() })
        }
        "parenthesized_expression" => type_expr(node.named_child(0)?, source, depth + 1),
        "object_creation_expression" => creation_type(node, source).map(TypeExpr::Declared),
        _ => None,
    }
}

/// the untyped parameter `parameter` of `lambda`, argument of a call on a receiver.
fn lambda_parameter(lambda: Node<'_>, parameter: usize, source: &[u8]) -> Option<DeclaredType> {
    let list = lambda.parent().filter(|p| p.kind() == "argument_list")?;
    let call = list.parent().filter(|c| c.kind() == "method_invocation")?;
    let arguments = arguments_of(call);
    let argument = arguments.iter().position(|a| a.id() == lambda.id())?;
    let on = type_expr(call.child_by_field_name("object")?, source, 1)?;
    let name = text(call.child_by_field_name("name")?, source);
    Some(DeclaredType {
        text: String::new(),
        at: lambda.start_byte(),
        expr: Some(Box::new(TypeExpr::Lambda { on: Box::new(on), name, arity: arguments.len(), argument, parameter })),
    })
}

fn text(node: Node<'_>, source: &[u8]) -> String {
    node.utf8_text(source).unwrap_or_default().to_owned()
}

fn class_node(mut node: Node<'_>) -> Option<Node<'_>> {
    while let Some(parent) = node.parent() {
        if matches!(
            parent.kind(),
            "class_declaration"
                | "interface_declaration"
                | "enum_declaration"
                | "record_declaration"
                | "annotation_type_declaration"
        ) || (matches!(parent.kind(), "object_creation_expression" | "enum_constant")
            && {
                let mut cursor = parent.walk();
                let found = parent.named_children(&mut cursor).any(|n| n.kind() == "class_body");
                found
            })
        {
            return Some(parent);
        }
        node = parent;
    }
    None
}

fn bindings(node: Node<'_>, source: &[u8], names: &mut HashSet<String>) {
    if matches!(
        node.kind(),
        "variable_declarator"
            | "formal_parameter"
            | "spread_parameter"
            | "catch_formal_parameter"
            | "enhanced_for_statement"
            | "type_pattern"
            | "type_parameter"
            | "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
    ) {
        if let Some(name) = node.child_by_field_name("name") {
            names.insert(text(name, source));
        } else if node.kind() == "type_parameter" {
            let mut cursor = node.walk();
            if let Some(name) = node
                .named_children(&mut cursor)
                .find(|n| n.kind() == "type_identifier")
            {
                names.insert(text(name, source));
            };
        }
    }
    // Single/inferred lambda parameters have no formal_parameter wrapper.
    if node.kind() == "lambda_expression" {
        if let Some(params) = node.child_by_field_name("parameters") {
            if params.kind() == "identifier" {
                names.insert(text(params, source));
            }
            let mut cursor = params.walk();
            for child in params.named_children(&mut cursor) {
                if child.kind() == "identifier" {
                    names.insert(text(child, source));
                }
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        bindings(child, source, names);
    }
}

impl Declaration {
    pub fn from_node(node: Node<'_>, source: &[u8]) -> Self {
        let class = class_node(node);
        let mut shadowed = HashSet::new();
        // Conservative: any value binding in this declaration or enclosing type
        // blocks use of an identically named type receiver, regardless of order.
        bindings(node, source, &mut shadowed);
        let mut ancestor = node.parent();
        while let Some(scope) = ancestor {
            if matches!(
                scope.kind(),
                "method_declaration" | "constructor_declaration"
            ) {
                bindings(scope, source, &mut shadowed);
            }
            if let Some(params) = scope.child_by_field_name("type_parameters") {
                bindings(params, source, &mut shadowed);
            }
            if matches!(
                scope.kind(),
                "class_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
                    | "record_declaration"
            ) {
                if let Some(body) = scope.child_by_field_name("body") {
                    let mut cursor = body.walk();
                    for child in body.named_children(&mut cursor) {
                        if matches!(
                            child.kind(),
                            "field_declaration"
                                | "class_declaration"
                                | "interface_declaration"
                                | "enum_declaration"
                                | "record_declaration"
                        ) {
                            bindings(child, source, &mut shadowed);
                        }
                    }
                }
            }
            ancestor = scope.parent();
        }
        Self {
            initializer_kind: None,
            owner: class.map(|n| (n.start_byte(), n.end_byte())),
            owner_kind: class.and_then(|c| match c.kind() {
                "class_declaration" => Some("class"),
                "interface_declaration" => Some("interface"),
                "enum_declaration" => Some("enum"),
                "record_declaration" => Some("record"),
                _ => None,
            }),
            start: node.start_byte(),
            end: node.end_byte(),
            inherited: class.is_some_and(|c| {
                c.child_by_field_name("superclass").is_some()
                    || c.child_by_field_name("interfaces").is_some()
                    || matches!(c.kind(), "object_creation_expression" | "enum_constant")
            }),
            top_level: class.is_some_and(|c| c.parent().is_some_and(|p| p.kind() == "program")),
            shadowed,
            constructor: !matches!(node.kind(), "method_declaration" | "annotation_type_element_declaration"),
            owner_parent: class.and_then(|c| owner_parent(c, source)),
            type_parameters: node
                .child_by_field_name("type_parameters")
                .map(|list| {
                    let mut cursor = list.walk();
                    let found: Vec<(String, bool)> = list
                        .named_children(&mut cursor)
                        .filter(|p| p.kind() == "type_parameter")
                        .filter_map(|p| {
                            let mut c = p.walk();
                            let children: Vec<Node<'_>> = p.named_children(&mut c).collect();
                            let name = children.iter().find(|n| matches!(n.kind(), "type_identifier" | "identifier"))?;
                            Some((text(*name, source), children.iter().any(|n| n.kind() == "type_bound")))
                        })
                        .collect();
                    found
                })
                .unwrap_or_default(),
        }
    }
}

impl TypeDecl {
    /// `simple` is empty for anonymous and enum-constant bodies; `body` holds the member declarations.
    pub fn from_node(node: Node<'_>, simple: String, supers: Vec<String>, body: Option<Node<'_>>, source: &[u8]) -> Self {
        // Member types are in scope in the whole body of the declaring type, top-level types in the
        // whole compilation unit, local types from their declaration to the end of the block.
        let scope = match node.parent() {
            None => (0, usize::MAX),
            Some(parent) => match parent.kind() {
                "program" => (0, usize::MAX),
                "class_body" | "interface_body" | "annotation_type_body" | "enum_body" => (parent.start_byte(), parent.end_byte()),
                "enum_body_declarations" => parent.parent().map_or((parent.start_byte(), parent.end_byte()), |b| (b.start_byte(), b.end_byte())),
                _ => (node.start_byte(), parent.end_byte()),
            },
        };
        let mut fields = Vec::new();
        if let Some(body) = body {
            declared_fields(body, source, &mut fields);
        }
        if node.kind() == "record_declaration" {
            if let Some(parameters) = node.child_by_field_name("parameters") {
                let mut cursor = parameters.walk();
                for p in parameters.named_children(&mut cursor) {
                    if let Some(name) = p.child_by_field_name("name") {
                        fields.push(text(name, source));
                    }
                }
            }
        }
        Self { simple, range: (node.start_byte(), node.end_byte()), fields, scope, members: body.map(|b| (b.start_byte(), b.end_byte())), supers }
    }
}

impl Evidence {
    /// the supertypes written in the header of the named type declared at `range`, and
    /// whether it is a member or local type (not top-level).
    pub(crate) fn header(&self, range: (usize, usize)) -> Option<(Vec<String>, bool)> {
        let t = self.types.iter().find(|t| t.range == range && !t.simple.is_empty())?;
        let mut supers = t.supers.clone();
        for (_, extends) in self.interface_extends.iter().filter(|(r, _)| *r == range) {
            supers.extend(extends.iter().filter(|s| !t.supers.contains(s)).cloned());
        }
        Some((supers, t.scope != (0, usize::MAX)))
    }

    /// the fields declared by the named type declared at `range`.
    pub(crate) fn fields(&self, range: (usize, usize)) -> Option<&[String]> {
        self.types.iter().find(|t| t.range == range && !t.simple.is_empty()).map(|t| t.fields.as_slice())
    }

    /// the type declared in this file that `text`, written as a supertype of the type declared
    /// at `child`, denotes by Java scoping; `None` when it is not provably such a declaration.
    pub(crate) fn resolve_supertype(&self, child: (usize, usize), text: &str) -> Option<usize> {
        self.resolve_type(child.0, text, 0)
    }

    fn resolve_type(&self, at: usize, text: &str, depth: usize) -> Option<usize> {
        if depth > 8 {
            return None;
        }
        // Type arguments do not change the declaration (Outer<T>.Inner, List<String>).
        let mut name = String::new();
        let mut nesting = 0usize;
        for c in text.chars() {
            match c {
                '<' => nesting += 1,
                '>' => nesting = nesting.checked_sub(1)?,
                _ if nesting == 0 && !c.is_whitespace() => name.push(c),
                _ => {}
            }
        }
        let segments: Vec<&str> = name.split('.').collect();
        if nesting != 0 || segments.iter().any(|s| s.is_empty() || !s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')) {
            return None;
        }
        let (mut current, rest) = match self.type_in_scope(at, segments[0], depth) {
            Some(found) => (found, &segments[1..]),
            None => {
                // Package-qualified top-level type of this file.
                let package: Vec<&str> = self.package.as_deref()?.split('.').collect();
                if segments.len() <= package.len() || segments[..package.len()] != package[..] {
                    return None;
                }
                let first = segments[package.len()];
                (self.unique(|t| t.simple == first && t.scope == (0, usize::MAX))?, &segments[package.len() + 1..])
            }
        };
        for segment in rest {
            let members = self.types[current].members?;
            current = self.unique(|t| t.simple == *segment && t.scope == members)?;
        }
        Some(current)
    }

    fn unique(&self, filter: impl Fn(&TypeDecl) -> bool) -> Option<usize> {
        let mut found = self.types.iter().enumerate().filter(|(_, t)| filter(t)).map(|(i, _)| i);
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }

    /// The innermost declaration of `simple` in scope at `at`, unless a member type inherited by an
    /// enclosing type in between may hide it (its supertypes are not all declared in this file).
    fn type_in_scope(&self, at: usize, simple: &str, depth: usize) -> Option<usize> {
        let contains = |(start, end): (usize, usize)| start <= at && at < end;
        let candidates: Vec<usize> = (0..self.types.len())
            .filter(|&i| self.types[i].simple == simple && contains(self.types[i].scope))
            .collect();
        let size = |i: usize| self.types[i].scope.1 - self.types[i].scope.0;
        let innermost = candidates.iter().copied().min_by_key(|&i| size(i))?;
        if candidates.iter().filter(|&&i| size(i) == size(innermost)).count() > 1 || self.types[innermost].range.0 == at {
            return None;
        }
        let scope = self.types[innermost].scope;
        for (index, enclosing) in self.types.iter().enumerate() {
            let Some(members) = enclosing.members else { continue };
            if contains(members) && scope.0 <= members.0 && members.1 <= scope.1 && members != scope
                && self.may_inherit_member(index, simple, depth + 1)
            {
                return None;
            }
        }
        Some(innermost)
    }

    fn may_inherit_member(&self, index: usize, simple: &str, depth: usize) -> bool {
        self.types[index].supers.iter().any(|text| match self.resolve_type(self.types[index].range.0, text, depth) {
            None => true,
            Some(target) => self.types[target].members.is_some_and(|members| {
                self.types.iter().any(|t| t.simple == simple && t.scope == members)
            }) || depth > 8 || self.may_inherit_member(target, simple, depth + 1),
        })
    }
}

/// the names of the fields, constants and enum constants a type body declares.
fn declared_fields(body: Node<'_>, source: &[u8], out: &mut Vec<String>) {
    let mut cursor = body.walk();
    for member in body.named_children(&mut cursor) {
        match member.kind() {
            "field_declaration" | "constant_declaration" => {
                let mut c = member.walk();
                for declarator in member.children_by_field_name("declarator", &mut c) {
                    if let Some(name) = declarator.child_by_field_name("name") {
                        out.push(text(name, source));
                    }
                }
            }
            "enum_constant" => {
                if let Some(name) = member.child_by_field_name("name") {
                    out.push(text(name, source));
                }
            }
            "enum_body_declarations" => declared_fields(member, source, out),
            _ => {}
        }
    }
}

/// the names bound by patterns anywhere in the file.
pub(crate) fn pattern_names(root: Node<'_>, source: &[u8]) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        match node.kind() {
            "type_pattern" | "record_pattern_component" => {
                let mut c = node.walk();
                for child in node.named_children(&mut c).filter(|n| n.kind() == "identifier") {
                    names.insert(text(child, source));
                }
            }
            "instanceof_expression" => {
                if let Some(name) = node.child_by_field_name("name") {
                    names.insert(text(name, source));
                }
            }
            _ => {}
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return names;
            }
        }
    }
}

/// The type a declaration of `type_node` (with the declarator's `dimensions` and initializer `value`) gives its
/// variable: a class or interface type as written, `var` only with `new T(…)` without a class body; None otherwise
/// (primitive, array, inferred).
fn usable_type(type_node: Option<Node<'_>>, dimensions: Option<Node<'_>>, value: Option<Node<'_>>, source: &[u8]) -> Option<DeclaredType> {
    let type_node = type_node?;
    if dimensions.is_some() {
        return None;
    }
    let written = match type_node.kind() {
        "type_identifier" if text(type_node, source) == "var" => {
            // `var x = a.b(…)` has the type of the call
            if let Some(call) = value.filter(|v| v.kind() == "method_invocation") {
                let expr = type_expr(call, source, 1)?;
                return Some(DeclaredType { text: String::new(), at: call.start_byte(), expr: Some(Box::new(expr)) });
            }
            let value = value.filter(|v| v.kind() == "object_creation_expression")?;
            let mut cursor = value.walk();
            if value.named_children(&mut cursor).any(|n| n.kind() == "class_body") {
                return None;
            }
            value.child_by_field_name("type")?
        }
        _ => type_node,
    };
    // a primitive type types an argument (never a receiver)
    if let Some(p) = primitive(written.kind(), &text(written, source)) {
        return Some(DeclaredType { text: p.to_owned(), at: written.start_byte(), expr: None });
    }
    matches!(written.kind(), "type_identifier" | "scoped_type_identifier" | "generic_type")
        .then(|| DeclaredType { text: text(written, source), at: written.start_byte(), expr: None })
}

/// The declarators named `name` of a local variable, field or constant declaration that end before `at`.
fn declarator_type(declaration: Node<'_>, name: &str, at: usize, source: &[u8]) -> Option<Option<DeclaredType>> {
    let mut cursor = declaration.walk();
    let declarator = declaration
        .children_by_field_name("declarator", &mut cursor)
        .find(|d| d.end_byte() <= at && d.child_by_field_name("name").is_some_and(|n| text(n, source) == name))?;
    Some(usable_type(
        declaration.child_by_field_name("type"),
        declarator.child_by_field_name("dimensions"),
        declarator.child_by_field_name("value"),
        source,
    ))
}

/// Locals declared directly in a block-like node before `at`.
fn block_local(block: Node<'_>, name: &str, at: usize, source: &[u8]) -> Option<Option<DeclaredType>> {
    let mut cursor = block.walk();
    let found = block
        .named_children(&mut cursor)
        .filter(|c| c.kind() == "local_variable_declaration" && c.start_byte() < at)
        .find_map(|c| declarator_type(c, name, at, source));
    found
}

/// A formal parameter named `name` in a `formal_parameters` node (Some(None): a varargs or untyped parameter).
fn parameter_type(parameters: Node<'_>, name: &str, source: &[u8]) -> Option<Option<DeclaredType>> {
    let mut cursor = parameters.walk();
    for parameter in parameters.named_children(&mut cursor) {
        match parameter.kind() {
            "formal_parameter" if parameter.child_by_field_name("name").is_some_and(|n| text(n, source) == name) => {
                return Some(usable_type(parameter.child_by_field_name("type"), parameter.child_by_field_name("dimensions"), None, source));
            }
            "spread_parameter" => {
                let mut c = parameter.walk();
                let declarator = parameter.named_children(&mut c).find(|n| n.kind() == "variable_declarator");
                if declarator.and_then(|d| d.child_by_field_name("name")).is_some_and(|n| text(n, source) == name) {
                    return Some(None);
                }
            }
            "identifier" if text(parameter, source) == name => return Some(None),
            _ => {}
        }
    }
    None
}

/// A field (or interface constant, record component, enum constant) named `name` declared by the type whose body is
/// `body`.
fn member_field(body: Node<'_>, name: &str, source: &[u8]) -> Option<Option<DeclaredType>> {
    let mut cursor = body.walk();
    for member in body.named_children(&mut cursor) {
        match member.kind() {
            "field_declaration" | "constant_declaration" => {
                if let Some(found) = declarator_type(member, name, usize::MAX, source) {
                    return Some(found);
                }
            }
            "enum_constant" if member.child_by_field_name("name").is_some_and(|n| text(n, source) == name) => return Some(None),
            "enum_body_declarations" => {
                if let Some(found) = member_field(member, name, source) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    let owner = body.parent()?;
    if owner.kind() == "record_declaration" {
        return parameter_type(owner.child_by_field_name("parameters")?, name, source);
    }
    None
}

/// the declared type of the variable `name` a call at `call` uses as receiver, by the
/// nearest declaration in scope (blocks, `for`, enhanced `for`, `catch`, resources, lambda and method parameters,
/// fields of the enclosing types). `field_only` (`this.x`): only a field of the innermost type. None when the
/// variable has no usable type or a field may be inherited from a supertype.
fn declared_type(call: Node<'_>, name: &str, field_only: bool, source: &[u8]) -> Option<DeclaredType> {
    let at = call.start_byte();
    let mut child = call;
    let mut current = call.parent();
    while let Some(scope) = current {
        let found = match scope.kind() {
            "class_body" | "interface_body" | "enum_body" => {
                let found = member_field(scope, name, source);
                if found.is_none() {
                    // an inherited field, or a type or package name: not provable here
                    let owner = scope.parent()?;
                    let mut cursor = owner.walk();
                    let has_supertypes = matches!(owner.kind(), "object_creation_expression" | "enum_constant")
                        || owner.child_by_field_name("superclass").is_some()
                        || owner.child_by_field_name("interfaces").is_some()
                        || owner.named_children(&mut cursor).any(|n| n.kind() == "extends_interfaces");
                    if has_supertypes || field_only {
                        return None;
                    }
                }
                found
            }
            _ if field_only => None,
            "block" | "constructor_body" | "switch_block_statement_group" => block_local(scope, name, at, source),
            "switch_block" => {
                let mut cursor = scope.walk();
                let groups: Vec<Node<'_>> = scope.named_children(&mut cursor).filter(|g| g.start_byte() < child.start_byte()).collect();
                groups.into_iter().rev().find_map(|g| block_local(g, name, at, source))
            }
            "for_statement" => {
                let mut cursor = scope.walk();
                let init: Vec<Node<'_>> = scope.children_by_field_name("init", &mut cursor).collect();
                init.into_iter()
                    .filter(|i| i.kind() == "local_variable_declaration" && *i != child)
                    .find_map(|i| declarator_type(i, name, at, source))
            }
            "enhanced_for_statement" => {
                let in_body = scope.child_by_field_name("body").is_some_and(|b| b == child);
                (in_body && scope.child_by_field_name("name").is_some_and(|n| text(n, source) == name)).then(|| {
                    usable_type(scope.child_by_field_name("type"), scope.child_by_field_name("dimensions"), None, source)
                })
            }
            "catch_clause" => {
                let mut cursor = scope.walk();
                let parameter = scope.named_children(&mut cursor).find(|n| n.kind() == "catch_formal_parameter");
                parameter.filter(|p| p.child_by_field_name("name").is_some_and(|n| text(n, source) == name)).map(|p| {
                    let mut c = p.walk();
                    let catch_type = p.named_children(&mut c).find(|n| n.kind() == "catch_type");
                    let types: Vec<Node<'_>> = catch_type.map(|t| {
                        let mut c = t.walk();
                        t.named_children(&mut c).collect()
                    }).unwrap_or_default();
                    match types.as_slice() {
                        [one] => usable_type(Some(*one), p.child_by_field_name("dimensions"), None, source),
                        _ => None,
                    }
                })
            }
            "try_with_resources_statement" => scope.child_by_field_name("resources").and_then(|resources| {
                let mut cursor = resources.walk();
                let found = resources
                    .named_children(&mut cursor)
                    .filter(|r| r.kind() == "resource" && r.end_byte() <= at)
                    .find(|r| r.child_by_field_name("name").is_some_and(|n| text(n, source) == name))
                    .map(|r| usable_type(r.child_by_field_name("type"), r.child_by_field_name("dimensions"), r.child_by_field_name("value"), source));
                found
            }),
            "lambda_expression" => scope.child_by_field_name("parameters").and_then(|parameters| match parameters.kind() {
                // an untyped parameter has the element type of the call's receiver
                "identifier" => (text(parameters, source) == name).then(|| lambda_parameter(scope, 0, source)),
                "inferred_parameters" => {
                    let mut cursor = parameters.walk();
                    let names: Vec<String> = parameters.named_children(&mut cursor).map(|n| text(n, source)).collect();
                    names.iter().position(|n| n == name).map(|i| lambda_parameter(scope, i, source))
                }
                _ => parameter_type(parameters, name, source),
            }),
            "method_declaration" | "constructor_declaration" => {
                scope.child_by_field_name("parameters").and_then(|p| parameter_type(p, name, source))
            }
            "program" => return None,
            _ => None,
        };
        if let Some(found) = found {
            return found.filter(|declared| !type_parameter_in_scope(call, &declared.text, source));
        }
        child = scope;
        current = scope.parent();
    }
    None
}

/// The first segment of a written type (`a.B<C>` -> `a`).
fn first_segment(text: &str) -> &str {
    let end = text.find(|c: char| c == '<' || c == '.' || c.is_whitespace()).unwrap_or(text.len());
    &text[..end]
}

/// A type parameter of an enclosing declaration has the type's first name (`<T> … T x`): not a repository type.
fn type_parameter_in_scope(node: Node<'_>, written: &str, source: &[u8]) -> bool {
    let first = first_segment(written);
    let mut current = node.parent();
    while let Some(scope) = current {
        if let Some(parameters) = scope.child_by_field_name("type_parameters") {
            let mut cursor = parameters.walk();
            let declared = parameters.named_children(&mut cursor).any(|p| {
                let mut c = p.walk();
                let found = p.named_children(&mut c).any(|n| n.kind() == "type_identifier" && text(n, source) == first);
                found
            });
            if declared {
                return true;
            }
        }
        current = scope.parent();
    }
    false
}

impl Evidence {
    /// what the server needs to resolve a declared receiver type: `typeStart` when it
    /// is a type of this file, else the written text and the types enclosing the declaration (their inherited member
    /// types may hide the name); None when the file cannot decide (a type of the same name declared here but not in
    /// scope).
    fn receiver_type(&self, declared: &DeclaredType) -> Option<serde_json::Value> {
        if let Some(expr) = &declared.expr {
            return Some(serde_json::json!({"expr": self.expr_json(expr)?}));
        }
        if let Some(index) = self.resolve_type(declared.at, &declared.text, 0) {
            return Some(serde_json::json!({"text": declared.text, "typeStart": self.types[index].range.0}));
        }
        let first = first_segment(&declared.text);
        if self.types.iter().any(|t| t.simple == first) {
            return None;
        }
        Some(serde_json::json!({"text": declared.text, "enclosing": self.enclosing(declared.at)}))
    }

    /// The types enclosing `at`: a named type by its start; an anonymous body by its written supertype (an enum
    /// constant body has none: its enum is an enclosing named type).
    fn enclosing(&self, at: usize) -> Vec<serde_json::Value> {
        self.types
            .iter()
            .filter(|t| t.range.0 < at && at < t.range.1)
            .map(|t| match t.simple.is_empty() {
                true => serde_json::json!({"supers": t.supers}),
                false => serde_json::json!(t.range.0),
            })
            .collect()
    }

    /// the argument types of a site for the server (`null`: unknown).
    fn args_json(&self, site: &Site, owner: Option<(usize, usize)>) -> serde_json::Value {
        let args: Vec<serde_json::Value> = site
            .args
            .iter()
            .map(|a| match a {
                None => serde_json::Value::Null,
                Some(ArgType::Prim(p)) => serde_json::json!({"prim": p}),
                Some(ArgType::Null) => serde_json::json!({"null": true}),
                Some(ArgType::Jdk(fqn)) => serde_json::json!({"jdk": fqn}),
                Some(ArgType::Declared(declared)) => match primitive_text(&declared.text).filter(|_| declared.expr.is_none()) {
                    Some(p) => serde_json::json!({"prim": p}),
                    None => self.receiver_type(declared).map_or(serde_json::Value::Null, |t| serde_json::json!({"type": t})),
                },
                // `this` of a named class; an anonymous body has no type node
                Some(ArgType::This) => match owner.filter(|o| self.types.iter().any(|t| t.range == *o && !t.simple.is_empty())) {
                    Some(o) => serde_json::json!({"type": {"typeStart": o.0}}),
                    None => serde_json::Value::Null,
                },
            })
            .collect();
        serde_json::Value::Array(args)
    }
}

fn primitive_text(written: &str) -> Option<&'static str> {
    ["byte", "short", "char", "int", "long", "float", "double", "boolean"].into_iter().find(|p| *p == written)
}

impl Evidence {
    /// the JSON of a type expression (`declared` as for the receiver type).
    fn expr_json(&self, expr: &TypeExpr) -> Option<serde_json::Value> {
        Some(match expr {
            TypeExpr::Declared(declared) => serde_json::json!({"declared": self.receiver_type(declared)?}),
            TypeExpr::Call { on, name, arity } => {
                serde_json::json!({"call": {"on": self.expr_json(on)?, "name": name, "arity": arity}})
            }
            TypeExpr::Lambda { on, name, arity, argument, parameter } => serde_json::json!({"lambda": {
                "on": self.expr_json(on)?, "name": name, "arity": arity, "argument": argument, "parameter": parameter}}),
        })
    }
}

impl Site {
    pub fn from_node(node: Node<'_>, source: &[u8], caller: usize) -> Self {
        let mut ancestor = node.parent();
        let mut deferred = false;
        while let Some(scope) = ancestor {
            if matches!(
                scope.kind(),
                "method_declaration" | "constructor_declaration"
            ) {
                break;
            }
            if scope.kind() == "lambda_expression" {
                deferred = true;
                break;
            }
            ancestor = scope.parent();
        }
        let method = node.kind() == "method_invocation";
        let name = node
            .child_by_field_name("name")
            .map(|n| text(n, source))
            .unwrap_or_default();
        let receiver = node.child_by_field_name("object").map(|n| text(n, source));
        let callee = if method {
            receiver
                .as_ref()
                .map(|r| format!("{r}.{name}"))
                .unwrap_or_else(|| name.clone())
        } else if node.kind() == "explicit_constructor_invocation" {
            node.child_by_field_name("constructor")
                .map(|n| text(n, source))
                .unwrap_or_default()
        } else {
            format!(
                "new {}",
                node.child_by_field_name("type")
                    .map(|n| text(n, source))
                    .unwrap_or_default()
            )
        };
        let arity = node
            .child_by_field_name("arguments")
            .map(|args| {
                let mut cursor = args.walk();
                args.named_children(&mut cursor)
                    .filter(|n| !matches!(n.kind(), "line_comment" | "block_comment"))
                    .count()
            })
            .unwrap_or(0);
        // a variable receiver (`x.m()`, `this.x.m()`) and its declared type;
        // also in a lambda body (its parameters and locals are scopes of the lookup)
        let (receiver_variable, declared) = match node.child_by_field_name("object").filter(|_| method) {
            Some(object) if object.kind() == "identifier" => {
                let variable = text(object, source);
                let declared = declared_type(node, &variable, false, source);
                (Some(variable), declared)
            }
            Some(object)
                if object.kind() == "field_access"
                    && object.child_by_field_name("object").is_some_and(|o| o.kind() == "this") =>
            {
                match object.child_by_field_name("field").filter(|f| f.kind() == "identifier") {
                    Some(field) => {
                        let variable = text(field, source);
                        let declared = declared_type(node, &variable, true, source);
                        (Some(variable), declared)
                    }
                    None => (None, None),
                }
            }
            // a call chain receiver (`a.b(…).m()`)
            Some(object) if matches!(object.kind(), "method_invocation" | "parenthesized_expression" | "object_creation_expression") => {
                match type_expr(object, source, 0) {
                    Some(expr) => (
                        Some(text(object, source)),
                        Some(DeclaredType { text: String::new(), at: object.start_byte(), expr: Some(Box::new(expr)) }),
                    ),
                    None => (None, None),
                }
            }
            _ => (None, None),
        };
        // the type a creation names (`new T(…)`, `new a.T<X>(…)`), never a qualified inner
        // creation `outer.new T()`; the explicit constructor invocation kind
        let constructed = (node.kind() == "object_creation_expression" && node.named_child(0).is_some_and(|c| c.kind() != "primary_expression"))
            .then(|| node.child_by_field_name("type"))
            .flatten()
            .filter(|t| matches!(t.kind(), "type_identifier" | "scoped_type_identifier" | "generic_type"))
            .map(|t| {
                let mut cursor = node.walk();
                let body = node.named_children(&mut cursor).any(|c| c.kind() == "class_body");
                (DeclaredType { text: text(t, source), at: node.start_byte(), expr: None }, body)
            });
        let delegation = (node.kind() == "explicit_constructor_invocation" && node.child_by_field_name("object").is_none())
            .then(|| node.child_by_field_name("constructor"))
            .flatten()
            .and_then(|c| match c.kind() {
                "this" => Some("this"),
                "super" => Some("super"),
                _ => None,
            });
        let args = arguments_of(node).into_iter().map(|a| arg_type(a, source, 0)).collect();
        Self {
            constructed,
            delegation,
            args,
            start: node.start_byte(),
            receiver_variable,
            declared,
            deferred,
            caller,
            callee,
            name,
            receiver,
            arity,
            method,
            line: node.start_position().row + 1,
            name_line: match node.kind() {
                "method_invocation" => node.child_by_field_name("name"),
                "object_creation_expression" => node.child_by_field_name("type"),
                _ => None,
            }
            .unwrap_or(node)
            .start_position()
            .row + 1,
            column: node.start_position().column + 1,
            end_line: node.end_position().row + 1,
            end_column: node.end_position().column + 1,
        }
    }
}

/// `closed`: the selection in the class alone, as if no supertype declared the name (the
/// server proves that across files).
fn resolve(ir: &CodeIR, evidence: &Evidence, site: &Site, closed: bool) -> Result<usize, &'static str> {
    if site.deferred {
        return Err("deferred_lambda_body");
    }
    if !site.method {
        return Err("constructor_binding_unproven");
    }
    let caller = &evidence.functions[site.caller];
    let receiver = site.receiver.as_deref();
    let type_receiver = receiver.is_some_and(|r| r != "this");
    let owner = match receiver {
        None | Some("this") => {
            // With arguments inherited overloads can alter type-based selection.
            // A unique fixed zero-arity declaration in the current class masks
            // an inherited declaration with that signature.
            if caller.inherited && site.arity > 0 && !closed {
                return Err("inherited_binding_unproven");
            }
            caller.owner.ok_or("unknown_owner")?
        }
        Some("super") => return Err("super_binding_unproven"),
        Some(name) => {
            if caller.shadowed.contains(name)
                || caller
                    .shadowed
                    .contains(name.split('.').next().unwrap_or(name))
            {
                return Err("shadowed_binding");
            }
            if !name
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.')
            {
                return Err("unknown_receiver");
            }
            let owners: HashSet<_> = ir
                .functions
                .iter()
                .zip(&evidence.functions)
                .filter(|(f, d)| {
                    d.top_level
                        && f.parent_class.as_deref().is_some_and(|class| {
                            class == name || class.rsplit('.').next() == Some(name)
                        })
                })
                .filter_map(|(_, d)| d.owner)
                .collect();
            if owners.len() != 1 {
                return Err("unknown_or_ambiguous_type_receiver");
            }
            *owners.iter().next().unwrap()
        }
    };
    let candidates: Vec<_> = ir
        .functions
        .iter()
        .zip(&evidence.functions)
        .enumerate()
        .filter(|(_, (f, d))| d.owner == Some(owner) && !d.constructor && f.name == site.name)
        .filter(|(_, (f, _))| {
            let varargs = f.parameters.last().is_some_and(|p| p.is_variadic);
            f.parameters.len() == site.arity
                || (varargs && site.arity >= f.parameters.len().saturating_sub(1))
        })
        .collect();
    // Include all overloads before checking static: an instance overload can
    // change selection or make a class-qualified invocation invalid.
    if candidates.len() > 1 {
        return Err("ambiguous_overload");
    }
    let Some((index, (function, _))) = candidates.first() else {
        return Err("missing_local_declaration");
    };
    if evidence.functions[*index].inherited && (site.arity > 0 || !function.parameters.is_empty()) && !closed {
        return Err("inherited_binding_unproven");
    }
    if type_receiver && !function.is_static {
        return Err("instance_type_receiver");
    }
    if ir.functions[site.caller].is_static && receiver.is_none() && !function.is_static {
        return Err("instance_from_static_context");
    }
    Ok(*index)
}

pub(crate) fn map_calls(
    ir: &CodeIR,
    evidence: &Evidence,
    graph: &mut CodeGraph,
    path: &Path,
    ids: &[NodeId],
) -> Result<(), ParserError> {
    if evidence.functions.len() != ir.functions.len()
        || ids.len() < ir.functions.len()
        || evidence
            .calls
            .iter()
            .any(|site| site.caller >= ir.functions.len())
    {
        return Err(ParserError::GraphError(
            "Invalid Java AST evidence".to_owned(),
        ));
    }
    let mut unresolved = vec![Vec::new(); ir.functions.len()];
    for site in &evidence.calls {
        let caller = ids[site.caller];
        let id = format!(
            "{}:{}:{}:{}:{}",
            path.display(),
            site.line,
            site.column,
            site.end_line,
            site.end_column
        );
        match resolve(ir, evidence, site, false) {
            Ok(target) => {
                let props = PropertyMap::new().with("resolver", "java_local_v1").with("resolved_by", "java_local_v1")
                    .with("resolver_evidence_version", 1i64).with("resolution_status", "resolved_static")
                    .with("binding", site.callee.clone()).with("is_direct", true).with("call_site_id", id)
                    .with("call_site_line", site.name_line as i64).with("call_site_column", site.column as i64)
                    .with("call_site_end_line", site.end_line as i64).with("call_site_end_column", site.end_column as i64);
                let props = if site.name_line == site.line { props } else { props.with("call_site_start_line", site.line as i64) };
                graph.add_edge(caller, ids[target], EdgeType::Calls, props).map_err(|e| ParserError::GraphError(e.to_string()))?;
            }
            Err(reason) => {
                let mut value = serde_json::json!({"callee": site.callee,
                    "line": site.line, "column": site.column, "endLine": site.end_line, "endColumn": site.end_column,
                    "callSiteId": id, "isDirect": site.method && site.receiver.is_none(), "reason": reason});
                if site.name_line != site.line {
                    value["nameLine"] = serde_json::json!(site.name_line);
                }
                // a same-class call blocked only by the supertypes carries the method the
                // class alone selects and the class; the server resolves it when no supertype declares the name.
                let same_class = matches!(site.receiver.as_deref(), None | Some("this"));
                if reason == "inherited_binding_unproven" && same_class {
                    if let (Ok(candidate), Some(owner)) = (resolve(ir, evidence, site, true), evidence.functions[site.caller].owner) {
                        value["name"] = serde_json::json!(site.name);
                        value["inheritedCandidate"] = serde_json::json!(evidence.functions[candidate].start);
                        value["ownerStart"] = serde_json::json!(owner.0);
                        // an anonymous or enum-constant body has no type node
                        if let Some(parent) = &evidence.functions[site.caller].owner_parent {
                            value["ownerParent"] = parent.clone();
                        }
                    }
                }
                // a same-class call of a name the named owner type does not declare at all
                // may be a method of `Object`/`Enum`/`Record`: the server decides it across the supertypes
                let caller = &evidence.functions[site.caller];
                if same_class
                    && site.method
                    && !site.deferred
                    && matches!(reason, "missing_local_declaration" | "inherited_binding_unproven")
                    && value.get("inheritedCandidate").is_none()
                {
                    // an anonymous body is a class, an enum constant body one of its enum
                    let kind = caller.owner_kind.or(match caller.owner_parent.as_ref().and_then(|p| p["kind"].as_str()) {
                        Some("anonymous") => Some("class"),
                        Some("enum_constant") => Some("enum"),
                        _ => None,
                    });
                    if let (Some(owner), Some(kind)) = (caller.owner, kind) {
                        let declared = ir.functions.iter().zip(&evidence.functions).any(|(f, d)| {
                            d.owner == Some(owner) && !d.constructor && f.name == site.name
                        });
                        if !declared {
                            value["jdkCandidate"] =
                                serde_json::json!({"name": site.name, "ownerStart": owner.0, "kind": kind});
                            if let Some(parent) = &caller.owner_parent {
                                value["jdkCandidate"]["ownerParent"] = parent.clone();
                            }
                        }
                    }
                }
                // a variable receiver with a declared class type: the server resolves
                // the type across files and `name` among its members and supertypes
                if let (Some(variable), Some(declared)) = (&site.receiver_variable, &site.declared) {
                    if !evidence.pattern_names.contains(variable) {
                        if let Some(mut receiver) = evidence.receiver_type(declared) {
                            receiver["name"] = serde_json::json!(site.name);
                            receiver["arity"] = serde_json::json!(site.arity);
                            receiver["args"] = evidence.args_json(site, caller.owner);
                            value["receiverType"] = receiver;
                        }
                    }
                }
                // the server selects the constructor of the created type by arity
                if let Some((created, body)) = &site.constructed {
                    if let Some(mut ty) = evidence.receiver_type(created) {
                        ty["arity"] = serde_json::json!(site.arity);
                        ty["anonymous"] = serde_json::json!(body);
                        ty["args"] = evidence.args_json(site, caller.owner);
                        value["constructorType"] = ty;
                    }
                }
                if let (Some(kind), Some(owner)) = (site.delegation, evidence.functions[site.caller].owner) {
                    if evidence.functions[site.caller].constructor {
                        value["constructorType"] = serde_json::json!({"delegation": kind, "ownerStart": owner.0, "arity": site.arity,
                            "args": evidence.args_json(site, caller.owner)});
                    }
                }
                // a same-class call left open by overloads or supertypes: the server selects
                // on the innermost (named) class's type
                if site.method
                    && same_class
                    && value.get("receiverType").is_none()
                    && value.get("inheritedCandidate").is_none()
                    && matches!(reason, "ambiguous_overload" | "inherited_binding_unproven" | "missing_local_declaration" | "deferred_lambda_body")
                {
                    if let Some(owner) = caller.owner.filter(|o| evidence.types.iter().any(|t| t.range == *o && !t.simple.is_empty())) {
                        value["receiverType"] = serde_json::json!({"typeStart": owner.0, "name": site.name, "arity": site.arity,
                            "args": evidence.args_json(site, caller.owner)});
                    }
                }
                // `T.m(…)` with `T` bound to no variable of the file: a static method of the
                // type `T` denotes, unless a field `T` may be inherited by an enclosing type (the server checks)
                if site.method && reason == "unknown_or_ambiguous_type_receiver" && value.get("receiverType").is_none() {
                    let written = site.receiver.as_deref().unwrap_or("");
                    let names = !written.is_empty()
                        && written.split('.').all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$'));
                    if names {
                        let declared = DeclaredType { text: written.to_owned(), at: site.start, expr: None };
                        if let Some(mut receiver) = evidence.receiver_type(&declared) {
                            receiver["name"] = serde_json::json!(site.name);
                            receiver["arity"] = serde_json::json!(site.arity);
                            receiver["args"] = evidence.args_json(site, caller.owner);
                            receiver["static"] = serde_json::json!(true);
                            receiver["scopes"] = serde_json::Value::Array(evidence.enclosing(site.start));
                            value["receiverType"] = receiver;
                        }
                    }
                }
                unresolved[site.caller].push(value);
            }
        }
    }
    for (index, sites) in unresolved.into_iter().enumerate() {
        let node = graph
            .get_node(ids[index])
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        let names: Vec<String> = sites
            .iter()
            .filter_map(|s| s["callee"].as_str().map(str::to_owned))
            .collect();
        let mut props = node
            .properties
            .clone()
            .with("language", "java")
            .with(
                "declaration_start_byte",
                evidence.functions[index].start as i64,
            )
            .with("declaration_end_byte", evidence.functions[index].end as i64)
            // the parameter types as written, for overload selection across files
            .with(
                "java_parameter_types",
                ir.functions[index]
                    .parameters
                    .iter()
                    .map(|p| p.type_annotation.clone().unwrap_or_default())
                    .collect::<Vec<String>>(),
            )
            .with("unresolved_count", sites.len() as i64)
            .with("unresolved_calls", names)
            .with(
                "unresolved_call_sites",
                serde_json::to_string(&sites)
                    .map_err(|e| ParserError::GraphError(e.to_string()))?,
            );
        if ir.functions[index].parameters.last().is_some_and(|p| p.is_variadic) {
            props = props.with("java_varargs", true);
        }
        if evidence.functions[index].constructor {
            props = props.with("java_constructor", true);
        }
        // the method's type parameters (all, and those with a bound)
        let type_parameters = &evidence.functions[index].type_parameters;
        if !type_parameters.is_empty() {
            props = props
                .with("java_method_type_parameters", type_parameters.iter().map(|(n, _)| n.clone()).collect::<Vec<String>>())
                .with("java_bounded_type_parameters", type_parameters.iter().filter(|(_, b)| *b).map(|(n, _)| n.clone()).collect::<Vec<String>>());
        }
        if let Some(kind) = evidence.functions[index].initializer_kind {
            props = props
                .with("is_synthetic", true)
                .with("execution_scope_kind", kind);
        }
        graph
            .update_node_properties(ids[index], props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    Ok(())
}

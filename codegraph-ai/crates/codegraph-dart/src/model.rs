// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// declarations, directives,
// supertypes and call sites of a Dart library file from the tree-sitter-dart 0.2.0 AST,
// with in-file resolution following Dart's lexical lookup: local scopes, then the
// members declared by the enclosing type, then the library's top-level declarations;
// anything else stays an explicit unresolved site.

use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Debug, Clone)]
pub struct Decl {
    pub name: String,
    pub kind: &'static str,
    pub line_start: usize,
    pub line_end: usize,
    pub parent: Option<usize>,
    pub is_static: bool,
    pub signature: String,
    /// Cyclomatic complexity of the body (callables with a body).
    pub complexity: Option<ComplexityMetrics>,
    /// Local functions: bytes from the declaration to the end of the enclosing block,
    /// where the name is in scope.
    pub scope: Option<(usize, usize)>,
    /// (element, annotation as written) of the declaration and its parameters
    pub annotations: Vec<(String, String)>,
}

impl Decl {
    pub fn is_type(&self) -> bool {
        matches!(self.kind, "class" | "mixin" | "enum" | "extension" | "extension_type")
    }
    fn is_callable(&self) -> bool {
        matches!(self.kind, "function" | "local_function" | "method" | "constructor" | "factory")
    }
}

#[derive(Debug, Clone)]
pub struct Directive {
    pub kind: &'static str,
    pub uri: String,
    pub prefix: Option<String>,
    pub show: Vec<String>,
    pub hide: Vec<String>,
    pub line: usize,
    /// `if (dart.library.x) 'uri'` configurations: the library depends on the platform.
    pub conditional: bool,
}

#[derive(Debug, Clone)]
pub struct Supertype {
    pub decl: usize,
    pub relation: &'static str,
    pub name: String,
    pub prefix: Option<String>,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    None,
    This,
    Super,
    Name(String),
    Prefixed(String, String),
    Expression,
    Cascade,
    /// `.name(...)` (dot shorthand): the receiver is the context type.
    Shorthand,
}

#[derive(Debug, Clone)]
pub struct Site {
    pub caller: Option<usize>,
    pub owner: Option<usize>,
    pub name: String,
    /// `method` (invocation), `new` (`new`/`const` instance creation), `function_expression`.
    pub kind: &'static str,
    pub target: Target,
    pub line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    /// Resolved declaration, or the reason it stays unresolved.
    pub resolution: Result<usize, &'static str>,
}

#[derive(Debug, Default)]
pub struct Model {
    pub decls: Vec<Decl>,
    pub directives: Vec<Directive>,
    pub supertypes: Vec<Supertype>,
    pub sites: Vec<Site>,
    /// Value bindings (parameters, variables) per enclosing callable.
    bindings: HashMap<usize, HashSet<String>>,
    /// Fields (and enum values, representation fields) per type: names in the type's
    /// scope that are not declarations of the graph.
    fields: HashMap<usize, HashSet<String>>,
    /// Top-level variables and type aliases: library names that are not graph nodes.
    pub top_level_names: Vec<String>,
    /// `typedef` declarations, mapped to Type nodes after resolution; never declarations of `decls`.
    pub typedefs: Vec<Typedef>,
}

/// a `typedef` (`typedef F = int Function(int);`, `typedef int F(int);`): searchable, never a target.
#[derive(Debug, Clone)]
pub struct Typedef {
    pub name: String,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
}

struct Walker<'a> {
    source: &'a [u8],
    model: Model,
}

const BINDING_FIELDS: &[(&str, &str)] = &[
    ("formal_parameter", "name"),
    ("initialized_variable_definition", "name"),
    ("for_statement", "name"),
    ("catch_clause", "exception"),
    ("catch_clause", "stack_trace"),
    ("variable_pattern", "name"),
];

pub fn analyze(root: Node, source: &[u8]) -> Model {
    let mut walker = Walker { source, model: Model::default() };
    let mut cursor = root.walk();
    let children: Vec<Node> = root.children(&mut cursor).collect();
    for child in children {
        walker.top_level(child);
    }
    let mut model = walker.model;
    resolve(&mut model);
    model
}

impl<'a> Walker<'a> {
    fn text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    /// the metadata written on a declaration (its `annotation` children) and on its
    /// parameters (searched in the header, never in a body).
    fn annotations_of(&self, node: Node, kind: &str, name: &str) -> Vec<(String, String)> {
        let element = match kind {
            "class" | "mixin" | "enum" | "extension" | "extension_type" => "type".to_owned(),
            "function" => "function".to_owned(),
            "field" | "variable" | "getter_field" => format!("field:{name}"),
            _ => "method".to_owned(),
        };
        let mut out = Vec::new();
        // the metadata of a class member is inside its `class_member` (before a field's `declaration`, or in the
        // `method_declaration`); at top level it is a child of the declaration node
        let mut anchor = node;
        let mut up = Some(node);
        while let Some(n) = up {
            if n.kind() == "class_member" {
                anchor = n;
                break;
            }
            if matches!(n.kind(), "class_body" | "source_file" | "program" | "block" | "function_body") {
                break;
            }
            up = n.parent();
        }
        fn metadata<'a>(n: Node<'a>, root: bool, out: &mut Vec<Node<'a>>) {
            if n.kind() == "annotation" {
                out.push(n);
                return;
            }
            if !root && matches!(n.kind(), "formal_parameter_list" | "function_body" | "class_body" | "block" | "enum_body" | "extension_body") {
                return;
            }
            let mut c = n.walk();
            for child in n.children(&mut c) {
                metadata(child, false, out);
            }
        }
        let mut found = Vec::new();
        metadata(anchor, true, &mut found);
        for annotation in found {
            out.push((element.clone(), self.text(annotation)));
        }
        // fields are not graph nodes: their metadata belongs to the type (`field:<name>`)
        if element == "type" {
            if let Some(body) = node.child_by_field_name("body") {
                let mut c = body.walk();
                for member in body.children(&mut c).filter(|m| m.kind() == "class_member") {
                    let mut mc = member.walk();
                    let children: Vec<Node> = member.children(&mut mc).collect();
                    let Some(declaration) = children.iter().find(|x| x.kind() == "declaration") else { continue };
                    fn names<'a>(n: Node<'a>, out: &mut Vec<Node<'a>>) {
                        if n.kind() == "initialized_identifier" || n.kind() == "static_final_declaration" {
                            if let Some(name) = n.child_by_field_name("name") {
                                out.push(name);
                            }
                            return;
                        }
                        if matches!(n.kind(), "function_body" | "block") {
                            return;
                        }
                        let mut c = n.walk();
                        for child in n.children(&mut c) {
                            names(child, out);
                        }
                    }
                    let mut field_names = Vec::new();
                    names(*declaration, &mut field_names);
                    let annotations: Vec<Node> = children.iter().copied().filter(|x| x.kind() == "annotation").collect();
                    for name in field_names {
                        for annotation in &annotations {
                            out.push((format!("field:{}", self.text(name)), self.text(*annotation)));
                        }
                    }
                }
            }
        }
        fn parameters<'a>(n: Node<'a>, out: &mut Vec<Node<'a>>) {
            if matches!(n.kind(), "function_body" | "class_body" | "block" | "enum_body" | "extension_body") {
                return;
            }
            if matches!(n.kind(), "formal_parameter" | "normal_formal_parameter" | "default_formal_parameter" | "default_named_parameter") {
                out.push(n);
                return;
            }
            let mut c = n.walk();
            for child in n.children(&mut c) {
                parameters(child, out);
            }
        }
        if element != "type" {
            let mut found = Vec::new();
            parameters(node, &mut found);
            for parameter in found {
                let mut annotations = Vec::new();
                let mut last_identifier = None;
                fn walk<'a>(n: Node<'a>, annotations: &mut Vec<Node<'a>>, last: &mut Option<Node<'a>>) {
                    if n.kind() == "annotation" {
                        annotations.push(n);
                        return;
                    }
                    if n.kind() == "identifier" {
                        *last = Some(n);
                    }
                    let mut c = n.walk();
                    for child in n.children(&mut c) {
                        walk(child, annotations, last);
                    }
                }
                walk(parameter, &mut annotations, &mut last_identifier);
                let pname = last_identifier.map(|n| self.text(n)).unwrap_or_default();
                for a in annotations {
                    out.push((format!("parameter:{pname}"), self.text(a)));
                }
            }
        }
        out
    }

    fn field_text(&self, node: Node, field: &str) -> Option<String> {
        node.child_by_field_name(field).map(|n| self.text(n))
    }

    /// First line after annotations and comments: the declaration proper.
    fn start_line(&self, node: Node) -> usize {
        let mut cursor = node.walk();
        let first = node
            .children(&mut cursor)
            .find(|c| !matches!(c.kind(), "annotation" | "comment" | "documentation_comment" | "_metadata"));
        match first {
            Some(child) if child.kind() == "method_declaration" || child.kind() == "declaration" => self.start_line(child),
            Some(child) => child.start_position().row + 1,
            None => node.start_position().row + 1,
        }
    }

    fn declare(&mut self, name: String, kind: &'static str, node: Node, parent: Option<usize>, is_static: bool) -> usize {
        let line_start = self.start_line(node);
        let signature = self.text(node).lines().find(|l| !l.trim_start().starts_with('@') && !l.trim().is_empty()).unwrap_or("").trim().to_string();
        let annotations = self.annotations_of(node, kind, &name);
        self.model.decls.push(Decl { name, kind, line_start, line_end: node.end_position().row + 1, parent, is_static, signature, complexity: None, scope: None, annotations });
        self.model.decls.len() - 1
    }

    fn uri(&self, node: Node) -> String {
        let text = self.text(node);
        let text = text.trim();
        text.trim_start_matches(['\'', '"']).trim_end_matches(['\'', '"']).to_string()
    }

    fn top_level(&mut self, node: Node) {
        match node.kind() {
            "import_or_export" => {
                let mut cursor = node.walk();
                let inner: Vec<Node> = node.children(&mut cursor).collect();
                for item in inner {
                    let (kind, spec) = match item.kind() {
                        "library_import" => ("import", item.named_child(0).unwrap_or(item)),
                        "library_export" => ("export", item),
                        _ => continue,
                    };
                    let Some(uri) = spec.child_by_field_name("uri") else { continue };
                    let conditional = Self::has_child(uri, "configuration_uri");
                    let uri = self.first_uri(uri);
                    let prefix = self.field_text(spec, "alias");
                    let mut show = Vec::new();
                    let mut hide = Vec::new();
                    let mut cursor = spec.walk();
                    for combinator in spec.children(&mut cursor).filter(|c| c.kind() == "combinator") {
                        let text = self.text(combinator);
                        let names: Vec<String> = {
                            let mut cursor = combinator.walk();
                            combinator.named_children(&mut cursor).map(|n| self.text(n)).collect()
                        };
                        if text.trim_start().starts_with("hide") { hide.extend(names) } else { show.extend(names) }
                    }
                    self.model.directives.push(Directive { kind, uri, prefix, show, hide, line: node.start_position().row + 1, conditional });
                }
            }
            "part_directive" | "part_of_directive" => {
                let kind = if node.kind() == "part_directive" { "part" } else { "part_of" };
                let uri = node.child_by_field_name("uri").map(|u| self.first_uri(u)).unwrap_or_else(|| {
                    let text = self.text(node);
                    let rest = text.trim_start_matches("part").trim().trim_start_matches("of").trim().trim_end_matches(';').trim();
                    rest.trim_matches(['\'', '"']).to_string()
                });
                self.model.directives.push(Directive { kind, uri, prefix: None, show: Vec::new(), hide: Vec::new(), line: node.start_position().row + 1, conditional: false });
            }
            "function_declaration" | "getter_declaration" | "setter_declaration" | "external_function_declaration"
            | "external_getter_declaration" | "external_setter_declaration" => {
                let Some(signature) = node.child_by_field_name("signature") else { return };
                let (name, kind) = self.signature_name(signature, None);
                let kind = if kind == "method" { "function" } else { kind };
                let index = self.declare(name, kind, node, None, false);
                self.walk(signature, Some(index), None);
                if let Some(body) = node.child_by_field_name("body") {
                    self.collect_parameters(signature, index);
                    self.measure(body, index);
                    self.walk(body, Some(index), None);
                }
            }
            "class_declaration" | "mixin_declaration" | "enum_declaration" | "extension_declaration" | "extension_type_declaration" => {
                self.type_declaration(node);
            }
            "top_level_variable_declaration" => {
                let names = self.variable_names(node);
                self.model.top_level_names.extend(names);
                self.walk(node, None, None);
            }
            // Annotations of the library and of type aliases may invoke constructors.
            "library_name" | "type_alias" => {
                if node.kind() == "type_alias" {
                    let mut cursor = node.walk();
                    let name = node.children(&mut cursor).find(|c| c.kind() == "type_identifier").map(|n| self.text(n));
                    if let Some(name) = &name {
                        let signature = self.text(node).lines().find(|l| !l.trim_start().starts_with('@') && !l.trim().is_empty()).unwrap_or("").trim().to_string();
                        let typedef = Typedef { name: name.clone(), line_start: self.start_line(node), line_end: node.end_position().row + 1, signature };
                        self.model.typedefs.push(typedef);
                    }
                    self.model.top_level_names.extend(name);
                }
                let mut cursor = node.walk();
                let annotations: Vec<Node> = node.children(&mut cursor).filter(|c| c.kind() == "annotation").collect();
                for annotation in annotations {
                    self.walk(annotation, None, None);
                }
            }
            "comment" | "script_tag" => {}
            _ => self.walk(node, None, None),
        }
    }

    fn first_uri(&self, node: Node) -> String {
        // configurable_uri → uri → string_literal; conditional imports keep the default.
        let mut current = node;
        while current.kind() != "string_literal" {
            match current.named_child(0) {
                Some(child) => current = child,
                None => break,
            }
        }
        self.uri(current)
    }

    fn type_declaration(&mut self, node: Node) {
        let kind = match node.kind() {
            "class_declaration" => "class",
            "mixin_declaration" => "mixin",
            "enum_declaration" => "enum",
            "extension_declaration" => "extension",
            _ => "extension_type",
        };
        let name = match kind {
            "extension_type" => node
                .child_by_field_name("name")
                .and_then(|n| n.named_child(0))
                .map(|n| self.text(n))
                .unwrap_or_default(),
            "extension" => self.field_text(node, "name").unwrap_or_else(|| "<unnamed>".to_string()),
            _ => self.field_text(node, "name").unwrap_or_default(),
        };
        let index = self.declare(name, kind, node, None, false);
        // Supertypes.
        let mut cursor = node.walk();
        let parts: Vec<Node> = node.children(&mut cursor).collect();
        for part in parts {
            match part.kind() {
                "superclass" => {
                    if let Some(t) = part.child_by_field_name("type") {
                        self.supertype(index, "extends", t);
                    }
                    let mut c = part.walk();
                    let mixins: Vec<Node> = part.children(&mut c).filter(|m| m.kind() == "mixins").collect();
                    for mixin in mixins {
                        self.supertype_list(index, "with", mixin);
                    }
                }
                "mixins" => self.supertype_list(index, "with", part),
                "interfaces" => self.supertype_list(index, "implements", part),
                // invocations nested in the type's annotations belong to the type
                "annotation" => self.walk(part, Some(index), Some(index)),
                _ => {}
            }
        }
        if let Some(field) = node.child_by_field_name("representation").and_then(|r| r.child_by_field_name("name")) {
            let name = self.text(field);
            self.model.fields.entry(index).or_default().insert(name);
        }
        let Some(body) = node.child_by_field_name("body") else { return };
        let mut cursor = body.walk();
        let members: Vec<Node> = body.children(&mut cursor).collect();
        for member in members {
            match member.kind() {
                "class_member" => {
                    let mut c = member.walk();
                    let declarations: Vec<Node> = member.children(&mut c).filter(|d| d.kind() == "declaration").collect();
                    for declaration in declarations {
                        let names = self.variable_names(declaration);
                        self.model.fields.entry(index).or_default().extend(names);
                    }
                    self.member(member, index)
                }
                "enum_constant" => {
                    if let Some(name) = self.field_text(member, "name") {
                        self.model.fields.entry(index).or_default().insert(name);
                    }
                    self.walk(member, Some(index), Some(index))
                }
                _ => {}
            }
        }
    }

    /// Names declared by a variable or field declaration (not the initializers).
    fn variable_names(&self, declaration: Node) -> Vec<String> {
        let mut names = Vec::new();
        let mut cursor = declaration.walk();
        for list in declaration.children(&mut cursor) {
            let mut c = list.walk();
            match list.kind() {
                "initialized_identifier_list" | "static_final_declaration_list" => {
                    names.extend(list.named_children(&mut c).filter_map(|item| self.field_text(item, "name")));
                }
                "identifier_list" => names.extend(list.named_children(&mut c).filter(|i| i.kind() == "identifier").map(|i| self.text(i))),
                _ => {}
            }
        }
        names
    }

    fn supertype_list(&mut self, decl: usize, relation: &'static str, list: Node) {
        let mut cursor = list.walk();
        let types: Vec<Node> = list.named_children(&mut cursor).filter(|t| t.kind() == "type").collect();
        for t in types {
            self.supertype(decl, relation, t);
        }
    }

    fn supertype(&mut self, decl: usize, relation: &'static str, t: Node) {
        // `type` → type_identifier, or prefixed `p.T` as two identifiers.
        let mut cursor = t.walk();
        let ids: Vec<String> = t.named_children(&mut cursor).filter(|c| c.kind() == "type_identifier").map(|c| self.text(c)).collect();
        let (prefix, name) = match ids.as_slice() {
            [name] => (None, name.clone()),
            [prefix, name, ..] if self.text(t).contains('.') => (Some(prefix.clone()), name.clone()),
            [name, ..] => (None, name.clone()),
            [] => return,
        };
        self.model.supertypes.push(Supertype { decl, relation, name, prefix, line: t.start_position().row + 1 });
    }

    /// (name, kind) of a member/function signature; `owner` is the class name for constructors.
    fn signature_name(&self, signature: Node, owner: Option<&str>) -> (String, &'static str) {
        let sig = if signature.kind() == "method_signature" { signature.named_child(0).unwrap_or(signature) } else { signature };
        match sig.kind() {
            "getter_signature" => (self.field_text(sig, "name").unwrap_or_default(), "getter"),
            "setter_signature" => (self.field_text(sig, "name").unwrap_or_default(), "setter"),
            "operator_signature" => (self.field_text(sig, "operator").unwrap_or_default(), "operator"),
            "constructor_signature" | "factory_constructor_signature" | "redirecting_factory_constructor_signature" | "constant_constructor_signature" => {
                let mut cursor = sig.walk();
                let names: Vec<String> = sig.children_by_field_name("name", &mut cursor).filter(|n| n.kind() == "identifier").map(|n| self.text(n)).collect();
                // `name()` without a return type parses like a constructor: it is one only
                // when it carries the type's name.
                if let (Some(owner), Some(first)) = (owner, names.first()) {
                    if first != owner && sig.kind() == "constructor_signature" {
                        return (first.clone(), "method");
                    }
                }
                let class = owner.map(str::to_owned).or_else(|| names.first().cloned()).unwrap_or_default();
                let name = match names.get(1) {
                    Some(named) => format!("{class}.{named}"),
                    None => class,
                };
                (name, if sig.kind() == "constructor_signature" || sig.kind() == "constant_constructor_signature" { "constructor" } else { "factory" })
            }
            _ => {
                // `set x(v)` / `get x` without a return type: `set`/`get` cannot name a type.
                let kind = match sig.child_by_field_name("return_type").map(|t| self.text(t)).as_deref() {
                    Some("set") => "setter",
                    Some("get") => "getter",
                    _ => "method",
                };
                (self.field_text(sig, "name").unwrap_or_default(), kind)
            }
        }
    }

    fn member(&mut self, member: Node, owner: usize) {
        let mut cursor = member.walk();
        let inner: Vec<Node> = member.children(&mut cursor).filter(|c| matches!(c.kind(), "method_declaration" | "declaration")).collect();
        for item in inner {
            let signature = if item.kind() == "method_declaration" {
                item.child_by_field_name("signature")
            } else {
                let mut c = item.walk();
                let found = item.children(&mut c).find(|s| s.kind().ends_with("_signature"));
                found
            };
            match signature {
                Some(signature) => {
                    let owner_name = self.model.decls[owner].name.clone();
                    let (name, kind) = self.signature_name(signature, Some(&owner_name));
                    // A member named like its type is a constructor (`external T(int a);`).
                    let kind = if kind == "method" && name == owner_name { "constructor" } else { kind };
                    let is_static = self.text(item).trim_start().starts_with("static") || self.text(signature).trim_start().starts_with("static");
                    let index = self.declare(name, kind, member, Some(owner), is_static);
                    self.collect_parameters(signature, index);
                    // Default values of parameters belong to the member.
                    self.walk(signature, Some(index), Some(owner));
                    // Initializer lists, redirections and bodies.
                    let mut c = item.walk();
                    // annotations too: invocations nested in them belong to the member
                    let rest: Vec<Node> = item.children(&mut c).filter(|n| n.id() != signature.id()).collect();
                    for part in rest {
                        if part.kind() == "function_body" {
                            self.measure(part, index);
                        }
                        self.walk(part, Some(index), Some(owner));
                    }
                }
                // Fields: initializers belong to the type.
                None => self.walk(item, Some(owner), Some(owner)),
            }
        }
    }

    fn measure(&mut self, body: Node, callable: usize) {
        let mut builder = ComplexityBuilder::new();
        complexity(body, &mut builder, self.source);
        self.model.decls[callable].complexity = Some(builder.build());
    }

    fn collect_parameters(&mut self, signature: Node, callable: usize) {
        self.collect_bindings(signature, callable);
    }

    /// The names a node binds. the parameter of a closure without a type (`(f) => …`) and the names of a
    /// destructuring (`final (a, [b]) = r`) have no field in the grammar.
    fn bound_names(&self, node: Node) -> Vec<String> {
        let mut names = Vec::new();
        for (_, field) in BINDING_FIELDS.iter().filter(|(kind, _)| node.kind() == *kind) {
            let mut cursor = node.walk();
            names.extend(node.children_by_field_name(field, &mut cursor).map(|n| self.text(n)));
        }
        if names.is_empty() && matches!(node.kind(), "formal_parameter" | "constant_pattern") {
            let mut cursor = node.walk();
            names.extend(node.named_children(&mut cursor).filter(|c| c.kind() == "identifier").map(|n| self.text(n)));
        }
        names
    }

    fn collect_bindings(&mut self, node: Node, callable: usize) {
        let names = self.bound_names(node);
        if !names.is_empty() {
            self.model.bindings.entry(callable).or_default().extend(names);
        }
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        for child in children {
            if child.kind() != "local_function_declaration" {
                self.collect_bindings(child, callable);
            }
        }
    }

    /// Walk expressions and statements: local functions, closures' parameters, sites.
    fn walk(&mut self, node: Node, caller: Option<usize>, owner: Option<usize>) {
        match node.kind() {
            "local_function_declaration" => {
                let mut cursor = node.walk();
                let signature = node.children(&mut cursor).find(|c| c.kind() == "function_signature");
                if let Some(signature) = signature {
                    let name = self.field_text(signature, "name").unwrap_or_default();
                    let index = self.declare(name, "local_function", node, caller, false);
                    let block_end = node.parent().map_or(node.end_byte(), |b| b.end_byte());
                    self.model.decls[index].scope = Some((node.start_byte(), block_end));
                    self.collect_parameters(signature, index);
                    self.walk(signature, Some(index), owner);
                    let mut cursor = node.walk();
                    let bodies: Vec<Node> = node.children(&mut cursor).filter(|c| c.kind() == "function_body").collect();
                    for body in bodies {
                        self.measure(body, index);
                        self.walk(body, Some(index), owner);
                    }
                }
                return;
            }
            "formal_parameter" | "initialized_variable_definition" | "for_statement" | "catch_clause" | "variable_pattern" | "constant_pattern" => {
                if let Some(caller) = caller {
                    let names = self.bound_names(node);
                    self.model.bindings.entry(caller).or_default().extend(names);
                }
            }
            "call_expression" => self.call(node, caller, owner),
            "cascade_call_expression" => {
                if node.child_by_field_name("property").is_some() {
                    let name = self.field_text(node, "property").unwrap_or_default();
                    self.site(caller, owner, name, "method", Target::Cascade, node);
                } else if let Some(function) = node.child_by_field_name("function") {
                    // `..a.b()`: invocation of the last member of a chain on the cascade.
                    match function.child_by_field_name("property") {
                        Some(property) => {
                            let name = self.text(property);
                            self.site_at(caller, owner, name, "method", Target::Expression, node, property);
                        }
                        None => {
                            let name = self.text(function);
                            self.site(caller, owner, name, "function_expression", Target::None, node);
                        }
                    }
                }
            }
            // `const .name(...)`: the arguments belong to the shorthand itself.
            "static_member_shorthand" if Self::has_child(node, "arguments") => {
                let mut cursor = node.walk();
                let member = node.named_children(&mut cursor).filter(|c| c.kind() == "identifier").last();
                let name = member.map(|m| self.text(m)).unwrap_or_else(|| "new".to_owned());
                self.site_at(caller, owner, name, "method", Target::Shorthand, node, member.unwrap_or(node));
            }
            "new_expression" | "const_object_expression" => {
                if let Some(t) = node.child_by_field_name("type") {
                    let mut cursor = node.walk();
                    let types: Vec<Node> = node.children_by_field_name("type", &mut cursor).collect();
                    let mut ids: Vec<String> = Vec::new();
                    for ty in &types {
                        let mut c = ty.walk();
                        ids.extend(ty.named_children(&mut c).filter(|n| n.kind() == "type_identifier").map(|n| self.text(n)));
                    }
                    let named = node.child_by_field_name("constructor").or_else(|| node.child_by_field_name("name")).map(|n| self.text(n));
                    let _ = t;
                    // The dotted name as written (prefix, type, constructor), without type
                    // arguments; prefix and named constructor are told apart on resolution.
                    let mut parts = ids;
                    parts.extend(named);
                    let name = parts.join(".");
                    self.site(caller, owner, name, "new", Target::None, node);
                }
            }
            // `: super(…)`, `: super.named(…)`, `: this(…)`, `: this.named(…)` call another constructor
            "initializer_list_entry" | "redirection" if Self::has_child(node, "super") || Self::has_child(node, "this") => {
                let mut cursor = node.walk();
                let named = node.named_children(&mut cursor).find(|c| c.kind() == "identifier").map(|n| self.text(n));
                let keyword = if Self::has_child(node, "super") { "super" } else { "this" };
                let name = named.map_or(keyword.to_owned(), |n| format!("{keyword}.{n}"));
                self.site_at(caller, owner, name, "delegate", Target::None, node, node);
            }
            _ => {}
        }
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        for child in children {
            self.walk(child, caller, owner);
        }
    }

    /// The arrow body of a function expression (`(..) => body`), else the node itself.
    /// tree-sitter-dart 0.2.0 closes an arrow body before a postfix selector, so
    /// `() => f(x)` arrives as `(() => f)(x)`; the selectors belong to the body.
    fn operand<'n>(&self, node: Node<'n>) -> Node<'n> {
        if node.kind() != "function_expression" {
            return node;
        }
        let Some(body) = node.child_by_field_name("body") else { return node };
        let mut cursor = body.walk();
        let arrow = body.children(&mut cursor).any(|c| c.kind() == "=>");
        if !arrow {
            return node;
        }
        // The selectors continue the rightmost operand of the arrow body: the right side
        // of an assignment or binary expression, the operand of `!`/`throw`/`await`, ...
        let mut current = body;
        loop {
            let last = (0..current.child_count()).rev().filter_map(|i| current.child(i)).find(|c| {
                c.is_named() || matches!(c.kind(), "this" | "super")
            });
            match last {
                Some(child) if child.kind() == "function_expression" => return self.operand(child),
                Some(child) if Self::postfix_operand_kind(child.kind()) => return child,
                Some(child) => current = child,
                None => return current,
            }
        }
    }

    fn has_child(node: Node, kind: &str) -> bool {
        let mut cursor = node.walk();
        let found = node.children(&mut cursor).any(|c| c.kind() == kind);
        found
    }

    fn postfix_operand_kind(kind: &str) -> bool {
        matches!(
            kind,
            "identifier" | "this" | "super" | "member_expression" | "call_expression" | "index_expression"
                | "null_aware_member_expression" | "null_aware_index_expression" | "null_assertion_expression"
                | "instantiation_expression" | "parenthesized_expression" | "new_expression" | "const_object_expression"
                | "string_literal" | "list_literal" | "set_or_map_literal" | "record_literal" | "constructor_tearoff"
                | "decimal_integer_literal" | "hex_integer_literal" | "decimal_floating_point_literal" | "true" | "false" | "null_literal"
                | "switch_expression" | "static_member_shorthand"
        )
    }

    /// Dotted identifiers of a (possibly prefixed, generic) type expression.
    fn dotted(&self, node: Node) -> Option<String> {
        match node.kind() {
            "identifier" | "type_identifier" => Some(self.text(node)),
            "member_expression" => {
                let object = self.dotted(self.operand(node.child_by_field_name("object")?))?;
                Some(format!("{object}.{}", self.field_text(node, "property")?))
            }
            "instantiation_expression" => self.dotted(self.operand(node.child_by_field_name("function")?)),
            _ => None,
        }
    }

    fn call(&mut self, node: Node, caller: Option<usize>, owner: Option<usize>) {
        let Some(function) = node.child_by_field_name("function") else { return };
        let mut function = self.operand(function);
        // Type arguments on the invoked function/method (`g<int>()`, `x.m<T>()`).
        if function.kind() == "instantiation_expression" {
            if let Some(inner) = function.child_by_field_name("function") {
                function = inner;
            }
        }
        // `Type<args>.name(...)` / `p.Type<args>.name(...)`: only a constructor can follow
        // type arguments with a member name (analyzer: instance creation).
        if function.kind() == "member_expression"
            && function.child_by_field_name("object").is_some_and(|o| self.operand(o).kind() == "instantiation_expression")
        {
            if let Some(name) = self.dotted(function) {
                // Line of the type name (analyzer: constructorName.beginToken).
                let at = self.operand(function.child_by_field_name("object").unwrap());
                self.site_at(caller, owner, name, "new", Target::None, function, at);
                return;
            }
        }
        match function.kind() {
            "identifier" => {
                let name = self.text(function);
                self.site_at(caller, owner, name, "method", Target::None, node, function);
            }
            "member_expression" | "null_aware_member_expression" => {
                let name = self.field_text(function, "property").unwrap_or_default();
                let target = match function.child_by_field_name("object").map(|o| self.operand(o)) {
                    None => {
                        let first = function.child(0).map(|c| c.kind().to_string()).unwrap_or_default();
                        match first.as_str() {
                            "this" => Target::This,
                            "super" => Target::Super,
                            _ => Target::Expression,
                        }
                    }
                    // `this`/`super` are anonymous tokens in the object field.
                    Some(object) if object.kind() == "this" => Target::This,
                    Some(object) if object.kind() == "super" => Target::Super,
                    Some(object) if object.kind() == "identifier" => Target::Name(self.text(object)),
                    Some(object) if object.kind() == "member_expression"
                        && object.child_by_field_name("object").is_some_and(|o| self.operand(o).kind() == "identifier") =>
                    {
                        let o = self.operand(object.child_by_field_name("object").unwrap());
                        Target::Prefixed(self.text(o), self.field_text(object, "property").unwrap_or_default())
                    }
                    Some(_) => Target::Expression,
                };
                let at = function.child_by_field_name("property").unwrap_or(function);
                self.site_at(caller, owner, name, "method", target, node, at);
            }
            "static_member_shorthand" => {
                let mut cursor = function.walk();
                let member = function.named_children(&mut cursor).filter(|c| c.kind() == "identifier").last();
                let name = member.map(|m| self.text(m)).unwrap_or_else(|| "new".to_owned());
                self.site_at(caller, owner, name, "method", Target::Shorthand, node, member.unwrap_or(function));
            }
            _ => {
                let name = self.text(function);
                self.site(caller, owner, name, "function_expression", Target::None, node);
            }
        }
    }

    fn site(&mut self, caller: Option<usize>, owner: Option<usize>, name: String, kind: &'static str, target: Target, node: Node) {
        let at = match kind {
            "method" => node.child_by_field_name("property").unwrap_or(node),
            "new" => node.child_by_field_name("type").unwrap_or(node),
            _ => node.child_by_field_name("arguments").unwrap_or(node),
        };
        self.site_at(caller, owner, name, kind, target, node, at);
    }

    /// `at` is the invoked name (analyzer: methodName, constructor type, argument list).
    fn site_at(&mut self, caller: Option<usize>, owner: Option<usize>, name: String, kind: &'static str, target: Target, node: Node, at: Node) {
        self.model.sites.push(Site {
            caller,
            owner,
            name,
            kind,
            target,
            line: at.start_position().row + 1,
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
            resolution: Err("unresolved"),
        });
    }
}

/// Decision points of a body (same counting as the previous visitor, 0.2.0 node kinds).
fn complexity(node: Node, builder: &mut ComplexityBuilder, source: &[u8]) {
    let scoped = matches!(node.kind(), "if_statement" | "for_statement" | "while_statement" | "do_statement" | "switch_statement");
    match node.kind() {
        "if_statement" | "if_element" => builder.add_branch(),
        "else" | "conditional_expression" | "switch_statement_case" | "switch_statement_default" | "switch_expression_case" => builder.add_branch(),
        "for_statement" | "while_statement" | "do_statement" | "for_element" => builder.add_loop(),
        "catch_clause" | "finally_clause" => builder.add_exception_handler(),
        "logical_and_expression" | "logical_or_expression" | "if_null_expression" => builder.add_logical_operator(),
        _ => {}
    }
    let _ = source;
    if scoped {
        builder.enter_scope();
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        complexity(child, builder, source);
    }
    if scoped {
        builder.exit_scope();
    }
}

/// Lexical lookup: local scopes, members declared by the enclosing type, top level.
fn resolve(model: &mut Model) {
    let decls = &model.decls;
    let top: HashMap<&str, Vec<usize>> = decls.iter().enumerate().filter(|(_, d)| d.parent.is_none()).fold(HashMap::new(), |mut m, (i, d)| {
        m.entry(d.name.as_str()).or_insert_with(Vec::new).push(i);
        m
    });
    let members = |owner: usize, name: &str| -> Vec<usize> {
        decls.iter().enumerate().filter(|(_, d)| d.parent == Some(owner) && d.name == name).map(|(i, _)| i).collect()
    };
    let unnamed_constructor = |class: usize| -> Option<usize> {
        let name = &decls[class].name;
        decls.iter().position(|d| d.parent == Some(class) && matches!(d.kind, "constructor" | "factory") && d.name == *name)
    };
    let has_constructors = |class: usize| decls.iter().any(|d| d.parent == Some(class) && matches!(d.kind, "constructor" | "factory"));
    let is_field = |owner: Option<usize>, name: &str| owner.is_some_and(|o| model.fields.get(&o).is_some_and(|f| f.contains(name)));
    let top_level_name = |name: &str| model.top_level_names.iter().any(|n| n == name);
    // Type declarations of this file reachable by name; a class name also stands for
    // its unnamed (or implicit default) constructor.
    let class_target = |name: &str| -> Option<usize> {
        let class = *top.get(name).filter(|v| v.len() == 1)?.first()?;
        if !decls[class].is_type() || decls[class].kind == "extension" || decls[class].kind == "mixin" {
            return None;
        }
        match unnamed_constructor(class) {
            Some(ctor) => Some(ctor),
            None if !has_constructors(class) && decls[class].kind == "class" => Some(class),
            None => None,
        }
    };
    let enclosing_callables = |caller: Option<usize>| -> Vec<usize> {
        let mut chain = Vec::new();
        let mut current = caller;
        while let Some(index) = current {
            if decls[index].is_type() {
                break;
            }
            chain.push(index);
            current = decls[index].parent;
        }
        chain
    };
    let mut resolutions = Vec::with_capacity(model.sites.len());
    for site in &model.sites {
        let chain = enclosing_callables(site.caller);
        let shadowed = chain.iter().any(|c| model.bindings.get(c).is_some_and(|b| b.contains(&site.name)));
        let resolution: Result<usize, &'static str> = match (&site.target, site.kind) {
            (_, "delegate") => Err("constructor_delegation"),
            (Target::None, "new") => {
                let (class, ctor) = site.name.split_once('.').map_or((site.name.as_str(), None), |(c, n)| (c, Some(n)));
                match ctor {
                    None => class_target(class).ok_or("not_in_file"),
                    Some(_) => top.get(class).filter(|v| v.len() == 1).and_then(|v| {
                        let found = members(v[0], &site.name);
                        (found.len() == 1 && matches!(decls[found[0]].kind, "constructor" | "factory")).then(|| found[0])
                    }).ok_or("not_in_file"),
                }
            }
            (Target::None, "method") => {
                // Local functions in scope at the site (block-scoped, from their
                // declaration; the innermost block wins). A same-named variable or
                // parameter anywhere in the enclosing callables may hide it.
                let local = chain.iter().find_map(|c| {
                    decls
                        .iter()
                        .enumerate()
                        .filter(|(_, d)| d.parent == Some(*c) && d.kind == "local_function" && d.name == site.name)
                        .filter(|(_, d)| d.scope.is_some_and(|(start, end)| start <= site.start_byte && site.start_byte < end))
                        .max_by_key(|(_, d)| d.scope.map(|(start, _)| start))
                        .map(|(i, _)| i)
                });
                if let (Some(local), false) = (local, shadowed) {
                    Ok(local)
                } else if local.is_some() {
                    Err("shadowed_binding")
                } else if shadowed {
                    // A parameter or variable: a function value, or one hiding a declaration.
                    let hides = top.contains_key(site.name.as_str()) || site.owner.is_some_and(|o| !members(o, &site.name).is_empty());
                    Err(if hides { "shadowed_binding" } else { "function_value" })
                } else {
                    let declared = site.owner.map(|o| members(o, &site.name)).unwrap_or_default();
                    if !declared.is_empty() {
                        match declared.as_slice() {
                            [one] if decls[*one].kind == "method" => Ok(*one),
                            [_] => Err("function_value"),
                            _ => Err("ambiguous"),
                        }
                    } else if is_field(site.owner, &site.name) {
                        Err("function_value")
                    } else if let Some(found) = top.get(site.name.as_str()) {
                        match found.as_slice() {
                            [one] if decls[*one].kind == "function" => Ok(*one),
                            [one] if decls[*one].is_type() => class_target(&site.name).ok_or("type_without_constructor"),
                            [_] => Err("function_value"),
                            _ => Err("ambiguous"),
                        }
                    } else if top_level_name(&site.name) {
                        // A top-level variable or a type alias of this file.
                        Err("function_value")
                    } else {
                        // Imported function or class, or an inherited member (implicit this).
                        Err(if site.owner.is_some() { "imported_or_inherited" } else { "imported" })
                    }
                }
            }
            (Target::This, _) => match site.owner.map(|o| members(o, &site.name)).unwrap_or_default().as_slice() {
                [one] if decls[*one].kind == "method" => Ok(*one),
                [] => Err("inherited_member"),
                _ => Err("function_value"),
            },
            (Target::Super, _) => Err("super_member"),
            (Target::Name(name), _) if !chain.iter().any(|c| model.bindings.get(c).is_some_and(|b| b.contains(name))) && !is_field(site.owner, name) && top.contains_key(name.as_str()) => {
                // `Type.member()`: a static member or named constructor of a type of this file.
                match top.get(name.as_str()).map(Vec::as_slice) {
                    Some([class]) if decls[*class].is_type() => {
                        let qualified = format!("{name}.{}", site.name);
                        let ctor = members(*class, &qualified);
                        let stat: Vec<usize> = members(*class, &site.name).into_iter().filter(|m| decls[*m].is_static && decls[*m].is_callable()).collect();
                        match (ctor.as_slice(), stat.as_slice()) {
                            ([c], []) if matches!(decls[*c].kind, "constructor" | "factory") => Ok(*c),
                            ([], [s]) => Ok(*s),
                            _ => Err("not_in_file"),
                        }
                    }
                    _ => Err("unknown_receiver"),
                }
            }
            // A receiver name free in this file: an import prefix or an imported type
            // (resolved across files), else a value.
            (Target::Name(name), _) | (Target::Prefixed(name, _), _) => {
                let bound = chain.iter().any(|c| model.bindings.get(c).is_some_and(|b| b.contains(name)));
                let free = !bound && !is_field(site.owner, name) && !top.contains_key(name.as_str()) && !top_level_name(name);
                Err(if free { "imported_receiver" } else { "unknown_receiver" })
            }
            (Target::Expression, _) | (Target::Cascade, _) | (Target::Shorthand, _) => Err("unknown_receiver"),
            _ => Err("unresolved"),
        };
        resolutions.push(resolution);
    }
    // Calls through an import prefix of this file: resolved across files.
    let prefixes: HashSet<String> = model.directives.iter().filter_map(|d| d.prefix.clone()).collect();
    for (site, resolution) in model.sites.iter_mut().zip(resolutions) {
        site.resolution = match (&site.target, resolution) {
            (Target::Name(name) | Target::Prefixed(name, _), Err("imported_receiver")) if prefixes.contains(name) => Err("import_prefix"),
            (_, r) => r,
        };
    }
}
